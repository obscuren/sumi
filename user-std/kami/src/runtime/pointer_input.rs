use super::*;
use sumi_proto::{
    screen::mods,
    window::{BUTTON, LocalInput, MOTION, SCROLL},
};

fn event(kind: u16, code: u16, value: i32, at: (i32, i32)) -> LocalInput {
    LocalInput {
        time_ns: 1,
        kind,
        code,
        value,
        mods: 0,
        position: Some(at),
    }
}
/// What the runtime does with a batch of input: it looks for a text drag, then the scene gets it.
fn receive(scene: &mut Scene, events: Vec<LocalInput>) -> Option<drag::Source> {
    let mut source = None;
    if exchange_press(&events).is_some() && scene.popup.is_none() {
        source = drag::Source::pressed(scene, &events);
    }
    // An error here ends the app.
    scene.dispatch_input(events, vec![]).unwrap();
    source
}

#[test]
fn a_press_in_the_padding_of_the_root_view_is_for_nothing() {
    let mut scene = Scene::new(|_| Column::new((Text::new("one line"),)).padding(8));
    scene.update(150, 90, 1).unwrap();
    // The padding is outside the view, and what is there has no view.
    assert_eq!(scene.tree.hit(2, 2), Some(1));
    for button in [1, 2] {
        for down in [1, 0] {
            let events = vec![event(BUTTON, button, down, (2, 2))];
            assert!(receive(&mut scene, events).is_none());
            scene.update(150, 90, 1).unwrap();
        }
    }
}

#[test]
fn only_a_plain_press_that_is_still_held_starts_a_text_drag() {
    let mut scene = Scene::new(|_| {
        Drawing::new("Text", |_, _| {}).on_text_drag(
            |_, _| DragText::new(1, "x".into(), DragOperation::Move, false),
            |_| {},
        )
    });
    scene.update(150, 90, 1).unwrap();
    let press = |button, down| event(BUTTON, button, down, (20, 20));
    let shift = LocalInput {
        mods: mods::SHIFT,
        ..press(1, 1)
    };
    let moved = || event(MOTION, 0, 0, (25, 20));
    for (events, starts) in [
        (vec![press(1, 1)], true),
        (vec![press(1, 1), moved()], true),
        (vec![press(1, 1), press(1, 0)], false),
        (vec![press(1, 1), press(1, 0), press(1, 1)], true),
        (vec![press(2, 1)], false),
        (vec![shift], false),
        (vec![moved()], false),
    ] {
        assert_eq!(
            receive(&mut scene, events.clone()).is_some(),
            starts,
            "{events:?}"
        );
    }
}

struct Dice(u64);
impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
    fn one<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())]
    }
}
/// A window with everything that takes a pointer, in one of three arrangements.
fn window(shape: usize, clicks: &State<u32>) -> Scene {
    let text = State::new("some words".to_owned());
    let secret = State::new(false);
    let row = State::new(vec![2]);
    let share = State::new(300);
    let clicks = clicks.clone();
    Scene::new(move |_| {
        // Each click builds the window anew, with another number of rows.
        let n = clicks.get();
        let click = clicks.clone();
        let menu = |m: Menu| {
            m.command(Command::SelectAll)
                .submenu("More", |m| m.command(Command::SelectAll))
        };
        let bar = MenuBar::new((MenuBar::item("Edit", menu), Button::menu("Extra", menu)));
        let controls = Row::new((
            Button::new("Go", move || click.set(click.get() + 1)),
            Button::command(Command::SelectAll),
            Checkbox::new("Check", secret.binding()),
            Text::new("Label"),
        ))
        .padding(5);
        let list = FileTree::new(
            (1..20 + u64::from(n % 3))
                .map(|i| (i, format!("Item {i}")))
                .collect(),
            row.binding(),
        )
        .context_menu(menu);
        let drawing = Drawing::new("Text", |_, _| {})
            .on_point(|_, _| {})
            .on_context_point(|_, _| {})
            .on_text_drag(
                |_, _| DragText::new(1, "x".into(), DragOperation::Move, false),
                |_| {},
            );
        let field = TextEditor::new(text.binding());
        let rows = (0..12).map(|i| Text::new(format!("Row {i}")).padding(3));
        let area = Scroll::new(rows.collect::<Vec<_>>()).padding(4);
        match shape {
            0 => Column::new((bar, controls, field, area, drawing)).padding(8),
            1 => Column::new((
                controls,
                Split::at(
                    (Scroll::new((list, area)).padding(6), drawing),
                    share.binding(),
                ),
                field,
            )),
            _ => Scroll::new((
                Split::new((drawing.padding(9), list.padding(2))),
                Row::new((area, field.padding(7))),
                Dialog::new((controls,)).padding(10),
            ))
            .padding(3),
        }
    })
}
#[test]
fn a_pointer_anywhere_never_ends_the_app() {
    let mut dice = Dice(0x5eed_2312_24a1);
    // The root, a bar, a menu, a click, a text drag and a list: each must have come by.
    let mut met = [0; 6];
    for shape in 0..3 {
        let clicks = State::new(0);
        let mut scene = window(shape, &clicks);
        let mut size = (300, 220, 1);
        for step in 0..3_000 {
            if step % 50 == 0 {
                size = dice.one(&[(300, 220, 1), (301, 500, 2), (90, 60, 1), (1, 1, 1)]);
            }
            scene.update(size.0, size.1, size.2).unwrap();
            let mut events = Vec::new();
            for _ in 0..=dice.below(3) {
                // Just inside and outside an element, which are the gaps and paddings too.
                // The whole window comes first, as a small one may show nothing else.
                let ids = std::iter::once(&1).chain(scene.controls.views.keys());
                let places: Vec<Rect> = ids
                    .filter_map(|&id| scene.tree.bounds(id))
                    .filter(|r| r.w > 0 && r.h > 0)
                    .collect();
                let r = dice.one(&places);
                let side = |dice: &mut Dice, at: i32, size: u32, all: u32| {
                    let end = at + size as i32;
                    let far = dice.one(&[i32::MIN, -1, all as i32, i32::MAX]);
                    let inside = at + dice.below(size as usize + 1) as i32;
                    dice.one(&[at - 1, at, end - 1, end, inside, inside, inside, far])
                };
                let x = side(&mut dice, r.x, r.w, size.0);
                let y = side(&mut dice, r.y, r.h, size.1);
                met[0] += u32::from(scene.tree.hit(x, y) == Some(1));
                let button = dice.one(&[1, 1, 1, 2]);
                let mut e = match dice.below(8) {
                    0..=2 => event(BUTTON, button, 1, (x, y)),
                    3 | 4 => event(BUTTON, button, 0, (x, y)),
                    5 => event(MOTION, 0, 0, (x, y)),
                    6 => {
                        let turns = dice.one(&[-2, -1, 1, 2, i32::MIN, i32::MAX]);
                        event(MOTION, SCROLL, turns, (x, y))
                    }
                    // A click.
                    _ => {
                        events.push(event(BUTTON, button, 1, (x, y)));
                        event(BUTTON, button, 0, (x, y))
                    }
                };
                e.mods = dice.one(&[0, 0, 0, mods::SHIFT]);
                events.push(e);
            }
            let source = receive(&mut scene, events);
            met[1] += u32::from(scene.tree.dragging().is_some());
            met[2] += u32::from(scene.popup.is_some());
            if let Some(source) = source {
                met[4] += 1;
                source.moved(&mut scene);
            }
            let focus = scene.focused().map(|id| scene.controls.views[&id].kind);
            met[5] += u32::from(focus == Some(Kind::List));
        }
        met[3] += clicks.get();
    }
    assert!(met.iter().all(|&times| times > 20), "{met:?}");
}

/// Paint a picture and let it come on screen.
fn show_at(scene: &mut Scene, high: u32) {
    assert!(scene.update(300, high, 1).is_ok());
    let mut pixels = vec![0; 300 * high as usize];
    let format = sumi_gfx::Format::Opaque;
    let mut canvas = Canvas::new(&mut pixels, 300, high, 300, 1, format).unwrap();
    scene.paint(&mut canvas, true).unwrap();
    scene.tree.picture_sent();
    scene.tree.picture_ended(true)
}
fn show(scene: &mut Scene) {
    show_at(scene, 200)
}
/// The app reads its files again while the last picture is still on screen.
#[test]
fn a_click_in_a_list_is_for_the_row_on_screen() {
    let turn = |scene: &mut Scene| assert!(scene.update(300, 200, 1).is_ok());
    // When the rows change, and when their picture comes: at the press or before the release.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum At {
        Before,
        Between,
        After,
    }
    use At::*;
    for (change, picture) in [
        (Before, After),
        (Before, Between),
        (Between, After),
        (Between, Between),
    ] {
        for button in [1, 2] {
            for (files, there) in [
                ((1..=30).rev().collect::<Vec<u64>>(), true),
                ((100..=103).chain(1..=30).collect(), true),
                ((1..=30).filter(|id| *id != 4).collect(), false),
            ] {
                let rows = State::new((1..=30).collect::<Vec<u64>>());
                let picked = State::new(vec![]);
                let (list, selection) = (rows.clone(), picked.clone());
                let mut scene = Scene::new(move |_| {
                    let files = list.get();
                    let files = files.iter().map(|i| (*i, format!("File {i}"))).collect();
                    FileTree::new(files, selection.binding())
                        .context_menu(|m| m.command(Command::SelectAll))
                        .key(7)
                });
                show(&mut scene);
                let list = scene.id(7).unwrap();
                let r = scene.tree.bounds(list).unwrap();
                let place = |scene: &Scene, id| {
                    let mut all = r.y..r.y + r.h as i32;
                    let top = all.find(|y| scene.tree.row_at(list, 9, *y) == Some(id));
                    top.unwrap() + 1
                };
                let press = |scene: &mut Scene, button, down, y| {
                    receive(scene, vec![event(BUTTON, button, down, (9, y))]);
                };
                let first = place(&scene, 1);
                press(&mut scene, 1, 1, first);
                press(&mut scene, 1, 0, first);
                assert_eq!(picked.get(), [1]);
                show(&mut scene);
                let y = place(&scene, 4);
                for at in [Before, Between] {
                    if change == at {
                        rows.set(files.clone());
                        turn(&mut scene)
                    }
                    if picture == at {
                        show(&mut scene)
                    }
                    if at == Before {
                        press(&mut scene, button, 1, y)
                    }
                }
                press(&mut scene, button, 0, y);
                let what = format!("{change:?} {picture:?} {button} {files:?}");
                let right = if there { 4 } else { 1 };
                assert_eq!(picked.get(), [right], "{what}");
                // A menu for a file that is gone would be for another one.
                assert_eq!(scene.popup.is_some(), button == 2 && there, "{what}");
                scene.dismiss();
                turn(&mut scene);
                // A key goes on from what is selected, wherever that is now.
                let at = files.iter().position(|id| *id == right).unwrap();
                scene.focus(list).unwrap();
                scene.key(0x51, 0, false);
                assert_eq!(picked.get(), [files[(at + 1) % files.len()]], "{what}");
            }
        }
    }
}
#[test]
fn a_menu_of_a_button_is_called_off_by_another_window() {
    let label = State::new("Go".to_owned());
    let text = label.clone();
    let mut scene = Scene::new(move |_| {
        Button::new(text.get(), || {})
            .context_menu(|m| m.command(Command::SelectAll))
            .key(7)
    });
    scene.update(300, 200, 1).unwrap();
    let r = scene.tree.bounds(scene.id(7).unwrap()).unwrap();
    for changes in [false, true] {
        let press = |down| vec![event(BUTTON, 2, down, (r.x + 5, r.y + 5))];
        receive(&mut scene, press(1));
        if changes {
            label.set("Stop".into());
            scene.update(300, 200, 1).unwrap();
        }
        receive(&mut scene, press(0));
        assert_eq!(scene.popup.is_some(), !changes);
        scene.dismiss();
    }
}
#[test]
fn a_click_is_for_nothing_where_the_list_was_not_on_screen() {
    for button in [1, 2] {
        let left = State::new(true);
        let picked = State::new(vec![]);
        let (shown, selection) = (left.clone(), picked.clone());
        let mut scene = Scene::new(move |_| {
            let files = |first: u64| {
                let files = first..first + 30;
                let files = files.map(|i| (i, format!("File {i}"))).collect();
                FileTree::new(files, selection.binding())
                    .context_menu(|m| m.command(Command::SelectAll))
                    .key(first)
            };
            let mut both = vec![files(101)];
            if shown.get() {
                both.insert(0, files(1))
            }
            Row::new(both)
        });
        show(&mut scene);
        let r = scene.tree.bounds(scene.id(1).unwrap()).unwrap();
        let at = (r.x + 5, r.y + 30);
        left.set(false);
        scene.update(300, 200, 1).unwrap();
        // The other list is there now, but nobody has seen it there.
        assert_eq!(scene.tree.hit(at.0, at.1), scene.id(101));
        for seen in [false, true] {
            if seen {
                show(&mut scene)
            }
            let click = [1, 0].map(|down| event(BUTTON, button, down, at));
            receive(&mut scene, click.into());
            assert_eq!(picked.get().len(), usize::from(seen), "{button}");
            assert_eq!(scene.popup.is_some(), seen && button == 2);
        }
    }
}
#[test]
fn a_row_stays_under_the_pointer_while_its_menu_is_open() {
    // At one of these heights at least the last row is cut off.
    for high in 196..224 {
        for turns in [0, 1, 2] {
            let picked = State::new(vec![]);
            let selection = picked.clone();
            let mut scene = Scene::new(move |_| {
                let files = (1..=60).map(|i| (i, format!("File {i}"))).collect();
                FileTree::new(files, selection.binding())
                    .context_menu(|m| m.command(Command::SelectAll))
                    .key(7)
            });
            show_at(&mut scene, high);
            let list = scene.id(7).unwrap();
            scene.focus(list).unwrap();
            scene.wheel(9, 9, turns).unwrap();
            show_at(&mut scene, high);
            let r = scene.tree.bounds(list).unwrap();
            let at = (9, r.y + r.h as i32 - 1);
            let row = |scene: &Scene| scene.tree.row_at(list, at.0, at.1);
            let before = row(&scene).unwrap();
            let click = [1, 0].map(|down| event(BUTTON, 2, down, at));
            receive(&mut scene, click.into());
            show_at(&mut scene, high);
            assert!(scene.popup.is_some());
            assert_eq!(picked.get(), [before]);
            assert_eq!(row(&scene), Some(before), "{high} {turns}");
            // The next key brings the row it chooses into view.
            scene.dismiss();
            scene.key(0x51, 0, false);
            show_at(&mut scene, high);
            assert_eq!(picked.get(), [before + 1]);
            let y = r.y + r.h as i32 - 1;
            let last = scene.tree.row_at(list, 9, y).unwrap();
            assert!(last > before, "{high} {turns}");
        }
    }
}
/// The desktop sends together what comes between two pictures.
#[test]
fn a_menu_opens_right_after_a_click_with_the_other_button() {
    let picked = State::new(vec![]);
    let files = State::new((1..=30).collect::<Vec<u64>>());
    let clicks = State::new(0);
    let (selection, list, count) = (picked.clone(), files.clone(), clicks.clone());
    let mut scene = Scene::new(move |_| {
        let files = list.get();
        let files = files.iter().map(|i| (*i, format!("File {i}"))).collect();
        let (clicked, list) = (count.clone(), list.clone());
        Column::new((
            Button::new(format!("Clicked {}", count.get()), move || {
                clicked.set(clicked.get() + 1);
                list.set((4..=30).collect())
            })
            .context_menu(|m| m.command(Command::SelectAll))
            .key(8),
            FileTree::new(files, selection.binding())
                .context_menu(|m| m.command(Command::SelectAll))
                .key(7),
        ))
    });
    show(&mut scene);
    let [button, list] = [8, 7].map(|key| scene.tree.bounds(scene.id(key).unwrap()).unwrap());
    let line = 20;
    let on = |r: sumi_gfx::Rect, down| (r.x + 5, r.y + 5 + down);
    let batch = |left, right| {
        let click = |button, at| [1, 0].map(|down| event(BUTTON, button, down, at));
        [click(1, left), click(2, right)].concat()
    };
    // Twice the same row, then two rows.
    for down in [0, line] {
        receive(&mut scene, batch(on(list, 0), on(list, down)));
        assert!(scene.popup.is_some(), "{down}");
        let row = scene.tree.chosen(scene.id(7).unwrap());
        assert_eq!(picked.get(), Vec::from_iter(row));
        // It is still open in the next picture.
        show(&mut scene);
        assert!(scene.popup.is_some(), "{down}");
        scene.dismiss();
    }
    // A button that changes at the click.
    receive(&mut scene, batch(on(button, 0), on(button, 0)));
    assert_eq!(clicks.get(), 1);
    assert!(scene.popup.is_some());
    scene.dismiss();
    // The left one took this file away, so there is no menu for it.
    files.set((1..=30).collect());
    show(&mut scene);
    receive(&mut scene, batch(on(button, 0), on(list, 0)));
    assert_eq!(files.get()[0], 4);
    assert!(scene.popup.is_none());
    // But what the click changed is still to be drawn.
    assert!(scene.update(300, 200, 1).unwrap());
}
