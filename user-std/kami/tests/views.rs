use kami::prelude::*;

#[test]
fn keyed_updates_preserve_the_editor_and_coalesce_changes() -> kami::Result<()> {
    let flipped = State::new(false);
    let name = State::new(String::from("Notes"));
    let show = flipped.clone();
    let value = name.clone();
    let mut scene = Scene::new(move |_| {
        let editor = TextEditor::new(value.binding()).key(21);
        let title = Text::new(value.get()).key(22);
        if show.get() {
            Column::new((title, editor))
        } else {
            Column::new((editor, title))
        }
    });
    assert!(scene.update(360, 200, 1)?);
    let id = scene.id(21).unwrap();
    scene.focus(id)?;
    scene.edit(Edit::SelectAll)?;
    scene.edit(Edit::Insert("Changed"))?;
    assert_eq!(name.get(), "Changed");
    scene.edit(Edit::SelectAll)?;
    flipped.set(true);
    assert!(scene.update(360, 200, 1)?);
    assert_eq!(scene.id(21), Some(id));
    assert_eq!(scene.focused(), Some(id));
    assert_eq!(scene.selection(id), Some("Changed"));
    assert!(!scene.update(360, 200, 1)?);
    Ok(())
}
#[test]
fn semantic_roles_clipped_paint_and_worker_lifetime() -> kami::Result<()> {
    use kami::{Canvas, Color, Rect, semantics::*};
    let draws = State::new(0);
    let n = draws.clone();
    let mut s = Scene::new(move |_| {
        let n = n.clone();
        Column::new((
            Text::new("Title"),
            Drawing::new("Chart", move |_, canvas| {
                n.set(n.get() + 1);
                canvas.fill(Rect::new(0, 0, 300, 200), Color::rgba(19, 39, 69, 255))
            }),
        ))
    });
    s.update(300, 200, 1)?;
    let mut pubsub = Publisher::new(Surface {
        session: 1,
        generation: 2,
        window: 3,
    });
    let snapshot = pubsub.publish(s.tree()).unwrap();
    assert!(
        snapshot
            .nodes
            .iter()
            .any(|n| n.role == Role::Canvas && n.label == "Chart")
    );
    assert!(snapshot.nodes.iter().any(|n| n.role == Role::Text));
    let mut pixels = vec![0; 60000];
    let mut canvas = Canvas::new(&mut pixels, 300, 200, 300, 1, sumi_gfx::Format::Opaque).unwrap();
    s.paint(&mut canvas, true)?;
    assert_eq!(draws.get(), 1);
    assert_ne!(pixels[0], pixels[150 * 300 + 100]);
    assert!(!s.update(300, 200, 1)?);
    let stale = s.work();
    s.change_document();
    assert!(!s.complete(stale, || panic!()));
    let ticket = s.work();
    let worker = std::thread::spawn(move || ticket);
    s.close();
    assert!(!s.complete(worker.join().unwrap(), || panic!()));
    Ok(())
}
#[test]
fn rebinding_same_key_drops_focus_and_old_subscription() -> kami::Result<()> {
    let a = State::new("A".to_owned());
    let b = State::new("B".to_owned());
    let choice = State::new(false);
    let (flip, first) = (choice.clone(), a.clone());
    let mut s = Scene::new(move |_| {
        TextEditor::new(if flip.get() {
            b.binding()
        } else {
            first.binding()
        })
        .key(9)
    });
    s.update(200, 100, 1)?;
    let id = s.id(9).unwrap();
    s.focus(id)?;
    choice.set(true);
    s.update(200, 100, 1)?;
    assert_ne!(s.id(9), Some(id));
    assert_eq!(s.focused(), None);
    a.set("detached".into());
    assert!(!s.update(200, 100, 1)?);
    Ok(())
}

#[test]
fn interactive_drawing_takes_focus_and_receives_local_input_outside_menus() -> kami::Result<()> {
    use sumi_proto::screen::mods;
    let points = State::new(vec![]);
    let keys = State::new(vec![]);
    let text = State::new(String::new());
    let (p, k, t) = (points.clone(), keys.clone(), text.clone());
    let mut scene = Scene::new(move |_| {
        let (p, k, t) = (p.clone(), k.clone(), t.clone());
        Column::new((
            Text::new(t.get()),
            Drawing::new("Passive", |_, _| {}).key(1),
            Drawing::new("Editor", |_, _| {})
                .key(2)
                .context_menu(|m| m.command(Command::Save))
                .on_point(move |x, y| {
                    let mut all = p.get();
                    all.push((x, y));
                    p.set(all)
                })
                .on_key(move |code, mods, repeat| {
                    let mut all = k.get();
                    all.push((code, mods, repeat));
                    k.set(all);
                    code != 0x2b
                })
                .on_text(move |s| t.set(t.get() + s)),
            Button::new("Other", || {}).key(3),
        ))
        .padding(8)
    });
    scene.update(500, 350, 1)?;
    let id = scene.id(2).unwrap();
    assert_eq!(scene.focused(), Some(id));
    assert!(scene.focus(scene.id(1).unwrap()).is_err());
    scene.commit_text("ßあ");
    scene.update(500, 350, 1)?;
    assert_eq!(scene.focused(), Some(id));
    scene.key(4, mods::CTRL, true);
    assert_eq!(keys.get(), vec![(4, mods::CTRL, true)]);
    scene.key(0x2b, 0, false);
    assert_eq!(scene.focused(), scene.id(3));
    scene.commit_text("ignored");
    let r = scene.tree().bounds(id).unwrap();
    for down in [true, false] {
        scene.pointer(r.x + 5, r.y + 4, false, down)?;
    }
    assert_eq!(points.get(), vec![(5, 4)]);
    assert_eq!(scene.focused(), Some(id));
    assert!(scene.keyboard_menu());
    scene.key(0x51, 0, false);
    scene.commit_text("blocked");
    scene.key(0x29, 0, false);
    assert_eq!(keys.get().len(), 2);
    assert_eq!(text.get(), "ßあ");
    scene.close();
    scene.commit_text("closed");
    assert_eq!(text.get(), "ßあ");
    Ok(())
}

#[test]
fn autofocus_restores_the_editor_without_stealing_focus_during_updates() -> kami::Result<()> {
    let shown = State::new(true);
    let query = State::new(String::new());
    let (active, field) = (shown.clone(), query.clone());
    let mut scene = Scene::new(move |_| {
        let mut controls = vec![
            Drawing::new("Editor", |_, _| {})
                .on_key(|_, _, _| true)
                .autofocus(true)
                .key(10),
        ];
        if active.get() {
            controls.push(TextEditor::new(field.binding()).key(11));
        }
        Column::new(controls)
    });
    scene.update(400, 200, 1)?;
    scene.focus(scene.id(11).unwrap())?;
    query.set("find".to_owned());
    scene.update(400, 200, 1)?;
    assert_eq!(scene.focused(), scene.id(11));
    shown.set(false);
    scene.update(400, 200, 1)?;
    assert_eq!(scene.focused(), scene.id(10));
    Ok(())
}

#[test]
fn one_key_measures_only_the_changed_text() -> kami::Result<()> {
    use kami::Canvas;
    let text = State::new(String::new());
    let mut scene = Scene::new(move |_| {
        let mut rows = vec![Text::new(text.get())];
        for i in 0..2_500 {
            rows.push(Text::new(format!("Label {i}")));
            rows.push(Button::new(format!("Button {i}"), || {}));
        }
        Column::new((
            TextEditor::new(text.binding()).autofocus(true),
            Scroll::new(rows),
        ))
    });
    let mut pixels = vec![0; 360 * 200];
    let mut show = |scene: &mut Scene| -> kami::Result<_> {
        scene.update(360, 200, 1)?;
        let mut c = Canvas::new(&mut pixels, 360, 200, 360, 1, sumi_gfx::Format::Opaque).unwrap();
        scene.paint(&mut c, true)?;
        Ok(scene.take_work())
    };
    assert!(show(&mut scene)?.measured >= 5_000);
    for typed in ["a", "ab", "abc"] {
        scene.edit(Edit::Insert(&typed[typed.len() - 1..]))?;
        let work = show(&mut scene)?;
        // Once in the font of the label and once in that of the field.
        assert!((1..=2).contains(&work.measured), "{work:?}");
        assert!((1..=8).contains(&work.arranged), "{work:?}");
        let drawn = scene.tree().drawn();
        assert_eq!(drawn.iter().filter(|t| *t == typed).count(), 2);
    }
    Ok(())
}

/// Draws the scene, and returns the texts that were drawn and the work it took.
fn show(scene: &mut Scene, scale: u8) -> kami::Result<(Vec<String>, sumi_ui::Work)> {
    let (w, h) = (360 * u32::from(scale), 200 * u32::from(scale));
    let mut pixels = vec![0; (w * h) as usize];
    scene.update(360, 200, scale)?;
    let format = sumi_gfx::Format::Opaque;
    let mut c = kami::Canvas::new(&mut pixels, w, h, w as usize, scale, format).unwrap();
    scene.paint(&mut c, true)?;
    Ok((scene.tree().drawn(), scene.take_work()))
}
/// 5,000 labels and buttons that scroll, below a field. The first label repeats what is typed.
#[test]
fn five_thousand_elements_open_scroll_and_take_typing() -> kami::Result<()> {
    let text = State::new(String::new());
    let mut scene = Scene::new(move |_| {
        let mut rows = vec![Text::new(text.get())];
        for i in 0..2_500 {
            rows.push(Text::new(format!("Label {i}")));
            rows.push(Button::new(format!("Button {i}"), || {}));
        }
        Column::new((
            TextEditor::new(text.binding()).key(1).autofocus(true),
            Scroll::new(rows).key(2),
        ))
    });
    let (drawn, work) = show(&mut scene, 1)?;
    assert!(drawn.contains(&"Label 0".to_owned()) && !drawn.contains(&"Label 2499".to_owned()));
    assert!(work.measured > 5_000 && work.arranged > 5_000, "{work:?}");
    scene.wheel(100, 100, i32::MAX)?;
    let (drawn, work) = show(&mut scene, 1)?;
    assert!(drawn.contains(&"Button 2499".to_owned()) && !drawn.contains(&"Label 0".to_owned()));
    assert_eq!(work.measured, 0);
    // The rows stay where they are while the field is typed in.
    for typed in ["a", "ab"] {
        scene.edit(Edit::Insert(&typed[typed.len() - 1..]))?;
        let (drawn, work) = show(&mut scene, 1)?;
        assert!(drawn.contains(&typed.to_owned()));
        assert!(drawn.contains(&"Button 2499".to_owned()));
        assert!(work.measured <= 2 && work.arranged <= 8, "{work:?}");
    }
    Ok(())
}

const PAGE_UP: u16 = 0x4b;
const PAGE_DOWN: u16 = 0x4e;
const HOME: u16 = 0x4a;
const END: u16 = 0x4d;
const LEFT: u16 = 0x50;
const RIGHT: u16 = 0x4f;
const UP: u16 = 0x52;
const DOWN: u16 = 0x51;
const TAB: u16 = 0x2b;

/// Where the top of an element is, also when it is out of sight.
fn top(scene: &Scene, key: u64) -> i32 {
    let id = scene.id(key).unwrap();
    -scene.tree().local_point(id, 0, 0).unwrap().1
}
#[test]
fn keys_scroll_a_focused_area() -> kami::Result<()> {
    let rows = |_: &_| {
        let rows = (1..=50).map(|i| Text::new(format!("Row {i}")).key(i));
        Column::new((
            Scroll::new(rows.collect::<Vec<_>>()).key(100),
            TextEditor::new(State::new(String::new()).binding()).key(101),
        ))
    };
    let mut scene = Scene::new(rows);
    show(&mut scene, 1)?;
    scene.key(TAB, 0, false);
    assert_eq!(scene.focused(), scene.id(100));
    let mut seen = Vec::new();
    let mut tops = Vec::new();
    for code in [PAGE_DOWN, PAGE_DOWN, PAGE_UP, DOWN, UP, END, HOME] {
        scene.key(code, 0, false);
        seen.extend(show(&mut scene, 1)?.0);
        tops.push(top(&scene, 1));
    }
    let page = tops[0];
    assert!(page < -100, "{tops:?}");
    assert_eq!((tops[1], tops[2]), (2 * page, page));
    assert!((page - 40..page).contains(&tops[3]), "{tops:?}");
    assert_eq!((tops[4], tops[6]), (page, 0));
    assert!(tops[5] < 5 * page, "{tops:?}");
    assert!(seen.contains(&"Row 50".to_owned()));
    // Every row comes by, page by page.
    let mut seen = show(&mut scene, 1)?.0;
    for _ in 0..20 {
        scene.key(PAGE_DOWN, 0, true);
        seen.extend(show(&mut scene, 1)?.0);
    }
    assert!((1..=50).all(|i| seen.contains(&format!("Row {i}"))));
    Ok(())
}
#[test]
fn page_keys_work_from_a_button_and_leave_text_keys_to_a_field() -> kami::Result<()> {
    let text = State::new("abc".to_owned());
    let mut scene = Scene::new(move |_| {
        let mut rows = vec![
            Button::new("Go", || {}).key(1),
            TextEditor::new(text.binding()).key(2),
        ];
        rows.extend((3..=50).map(|i| Text::new(format!("Row {i}"))));
        Scroll::new(rows).key(100)
    });
    show(&mut scene, 1)?;
    scene.focus(scene.id(1).unwrap())?;
    for (code, moves) in [(PAGE_DOWN, true), (HOME, true), (DOWN, true), (UP, true)] {
        let before = top(&scene, 1);
        scene.key(code, 0, false);
        show(&mut scene, 1)?;
        assert_eq!(top(&scene, 1) != before, moves, "{code:#x}");
    }
    let field = scene.id(2).unwrap();
    scene.focus(field)?;
    for code in [HOME, END, UP, DOWN] {
        scene.key(code, 0, false);
        show(&mut scene, 1)?;
        assert_eq!(top(&scene, 1), 0, "{code:#x}");
    }
    scene.key(PAGE_DOWN, 0, false);
    show(&mut scene, 1)?;
    assert!(top(&scene, 1) < 0);
    assert_eq!(scene.focused(), Some(field));
    // The caret is at the end. Typing brings the field back.
    assert_eq!(scene.tree().bounds(field).unwrap().h, 0);
    scene.edit(Edit::Insert("d"))?;
    show(&mut scene, 1)?;
    assert_eq!(top(&scene, 2), 0);
    assert_eq!(scene.tree().value(field), Some("abcd"));
    Ok(())
}
#[test]
fn autofocus_and_tab_scroll_into_view() -> kami::Result<()> {
    let first = State::new(true);
    let when = first.clone();
    let mut scene = Scene::new(move |_| {
        let row = |i| {
            Button::new(format!("Row {i}"), || {})
                .key(i)
                .autofocus(when.get() && i == 40)
        };
        Scroll::new((1..=50).map(row).collect::<Vec<_>>()).key(100)
    });
    show(&mut scene, 1)?;
    assert_eq!(scene.focused(), scene.id(40));
    let whole = |scene: &Scene, key| {
        let r = scene.tree().bounds(scene.id(key).unwrap()).unwrap();
        r.h > 20
    };
    assert!(whole(&scene, 40) && !whole(&scene, 1));
    // Several keys may come before the next picture.
    for _ in 0..10 {
        scene.key(TAB, 0, false);
    }
    show(&mut scene, 1)?;
    assert_eq!(scene.focused(), scene.id(50));
    assert!(whole(&scene, 50));
    // A rebuild leaves the view where the person moved it.
    scene.wheel(20, 100, -5)?;
    show(&mut scene, 1)?;
    let before = top(&scene, 1);
    first.set(false);
    show(&mut scene, 1)?;
    assert_eq!(top(&scene, 1), before);
    // An area may ask for the focus too, also when there is nothing to scroll yet.
    for rows in [2, 50] {
        let mut scene = Scene::new(move |_| {
            let rows = (0..rows).map(|i| Text::new(format!("Row {i}")));
            Scroll::new(rows.collect::<Vec<_>>())
                .key(100)
                .autofocus(true)
        });
        show(&mut scene, 1)?;
        assert_eq!(scene.focused(), scene.id(100).filter(|_| rows == 50));
    }
    // One that cannot have it does not pull the view back at each rebuild.
    let title = State::new("a".to_owned());
    let label = title.clone();
    let mut scene = Scene::new(move |_| {
        let small = Scroll::new((Text::new(label.get()),)).autofocus(true);
        let rows = (0..50).map(|i| Text::new(format!("Row {i}")).key(10 + i));
        Scroll::new([small].into_iter().chain(rows).collect::<Vec<_>>())
    });
    show(&mut scene, 1)?;
    scene.wheel(20, 100, 9)?;
    show(&mut scene, 1)?;
    let before = top(&scene, 10);
    title.set("b".into());
    show(&mut scene, 1)?;
    assert_eq!((top(&scene, 10), scene.focused()), (before, None));
    Ok(())
}

/// Two parts of a split, with something to remember in the first.
fn parts(title: String, text: &State<String>) -> (View, View) {
    (
        Column::new((Text::new(title), TextEditor::new(text.binding()).key(5))).key(1),
        Drawing::new("Details", |_, _| {}).key(2),
    )
}
/// The place of the divider, just after the first part.
fn divider(scene: &Scene) -> i32 {
    let r = scene.tree().bounds(scene.id(1).unwrap()).unwrap();
    r.x + r.w as i32
}
#[test]
fn a_dragged_split_survives_a_rebuild() -> kami::Result<()> {
    let title = State::new("a".to_owned());
    let text = State::new(String::new());
    let share = State::new(500);
    for bound in [false, true] {
        let (label, field, at) = (title.clone(), text.clone(), share.clone());
        let mut scene = Scene::new(move |_| {
            let parts = parts(label.get(), &field);
            if bound {
                Split::at(parts, at.binding()).key(9)
            } else {
                Split::new(parts).key(9)
            }
        });
        show(&mut scene, 1)?;
        scene.focus(scene.id(5).unwrap())?;
        let (ids, start) = ([1, 5, 9].map(|key| scene.id(key)), divider(&scene));
        scene.pointer(start + 1, 100, false, true)?;
        for (by, text) in [(40, "b"), (-30, "c"), (90, "d")] {
            scene.motion(start + 1 + by, 150);
            show(&mut scene, 1)?;
            assert_eq!(divider(&scene), start + by);
            // The window is built anew while the button is down.
            title.set(format!("{text} {bound}"));
            show(&mut scene, 1)?;
            assert_eq!(divider(&scene), start + by);
        }
        // The release also counts as a last step.
        scene.pointer(start + 61, 100, false, false)?;
        scene.motion(start, 100);
        show(&mut scene, 1)?;
        assert_eq!(divider(&scene), start + 60);
        // All elements are still the same, and so is the focus.
        assert_eq!([1, 5, 9].map(|key| scene.id(key)), ids);
        assert_eq!(scene.focused(), ids[1]);
        assert_eq!(share.get() != 500, bound);
    }
    // The app can move it too, and a value that is too large is no error.
    let (at, field) = (share.clone(), text.clone());
    let mut scene = Scene::new(move |_| Split::at(parts("a".into(), &field), at.binding()).key(9));
    for value in [1_000, 9_999, 250] {
        share.set(value);
        show(&mut scene, 1)?;
        assert_eq!(share.get(), value);
    }
    assert_eq!(divider(&scene), (360 - 4) / 4);
    Ok(())
}
#[test]
fn a_splitter_moves_by_arrow_keys() -> kami::Result<()> {
    let text = State::new(String::new());
    let share = State::new(500);
    for bound in [false, true] {
        let (field, at) = (text.clone(), share.clone());
        let mut scene = Scene::new(move |_| {
            let parts = parts("a".into(), &field);
            if bound {
                Split::at(parts, at.binding()).key(9)
            } else {
                Split::new(parts).key(9)
            }
        });
        show(&mut scene, 1)?;
        scene.key(TAB, 0, false);
        assert_eq!(scene.focused(), scene.id(9));
        let mut places = vec![divider(&scene)];
        for code in [LEFT, LEFT, RIGHT, END, HOME] {
            scene.key(code, 0, false);
            show(&mut scene, 1)?;
            places.push(divider(&scene));
            // The app hears of each step, if it asked for it.
            let now = scene.tree().share(scene.id(9).unwrap()).unwrap();
            assert_eq!(share.get(), if bound { now } else { 500 });
        }
        assert!(places[1] < places[0] && places[2] < places[1], "{places:?}");
        assert_eq!(places[3], places[1]);
        assert_eq!(places[4], 360 - 4);
        assert!(places[5] < places[2], "{places:?}");
        assert_eq!(scene.focused(), scene.id(9));
        // Two keys before the next picture are two steps.
        for code in [RIGHT, RIGHT] {
            scene.key(code, 0, true);
        }
        show(&mut scene, 1)?;
        assert_eq!(divider(&scene) - places[5], 2 * (places[0] - places[1]));
    }
    Ok(())
}
#[test]
fn a_held_bar_keeps_the_pointer() -> kami::Result<()> {
    let clicks = State::new(0);
    let n = clicks.clone();
    let mut scene = Scene::new(move |_| {
        let n = n.clone();
        let rows = (0..50).map(|i| Text::new(format!("Row {i}")).key(10 + i));
        Column::new((
            Button::new("Go", move || n.set(n.get() + 1)).key(1),
            Scroll::new(rows.collect::<Vec<_>>())
                .key(2)
                .context_menu(|m| m.command(Command::Open))
                .on_command(Command::Open, |_| true, |_| {}),
        ))
    });
    show(&mut scene, 1)?;
    let area = scene.tree().bounds(scene.id(2).unwrap()).unwrap();
    let (x, y) = (area.x + area.w as i32 - 5, area.y + 5);
    let button = scene.tree().bounds(scene.id(1).unwrap()).unwrap();
    let hold = |scene: &mut Scene| -> kami::Result<i32> {
        scene.pointer(x, y, false, true)?;
        scene.motion(x, y + 20);
        show(scene, 1)?;
        Ok(top(scene, 10))
    };
    let held = hold(&mut scene)?;
    assert!(held < 0);
    // The wheel and the other button do nothing meanwhile, and the release presses nothing.
    scene.wheel(20, 100, 3)?;
    for down in [true, false] {
        scene.pointer(x, y + 20, true, down)?;
    }
    show(&mut scene, 1)?;
    assert_eq!(top(&scene, 10), held);
    assert!(scene.menu_rows().is_empty());
    // Another size of the window does not end it.
    scene.update(360, 190, 1)?;
    scene.pointer(button.x + 5, button.y + 5, false, false)?;
    show(&mut scene, 1)?;
    assert_eq!((top(&scene, 10), clicks.get()), (area.y, 0));
    // When the window loses the focus, the release may go elsewhere.
    let held = hold(&mut scene)?;
    scene.cancel();
    scene.motion(x, y);
    show(&mut scene, 1)?;
    assert_eq!(top(&scene, 10), held);
    // A press after a lost release starts anew.
    scene.pointer(x, y + 20, false, true)?;
    scene.pointer(button.x + 5, button.y + 5, false, true)?;
    show(&mut scene, 1)?;
    assert_eq!(top(&scene, 10), held);
    scene.pointer(button.x + 5, button.y + 5, false, false)?;
    assert_eq!(clicks.get(), 1);
    Ok(())
}
#[test]
fn a_press_beside_a_divider_is_not_for_what_is_there() -> kami::Result<()> {
    let clicks = State::new(0);
    let n = clicks.clone();
    let mut scene = Scene::new(move |_| {
        let n = n.clone();
        Split::new((
            Button::new("Go", move || n.set(n.get() + 1)).key(1),
            Button::command(Command::Open).key(2),
        ))
    });
    show(&mut scene, 1)?;
    let start = divider(&scene);
    // The last pixels of a button, and the first of a button in a tool bar.
    for x in [start - 4, start + 4 + 3] {
        scene.pointer(x, 100, false, true)?;
        scene.motion(x + 20, 100);
        show(&mut scene, 1)?;
        assert_eq!(divider(&scene), start + 20);
        scene.pointer(x, 100, false, false)?;
        show(&mut scene, 1)?;
        assert_eq!((divider(&scene), clicks.get()), (start, 0));
    }
    scene.pointer(start - 5, 100, false, true)?;
    scene.pointer(start - 5, 100, false, false)?;
    assert_eq!(clicks.get(), 1);
    Ok(())
}
#[test]
fn a_tool_bar_leaves_an_unfinished_composition() -> kami::Result<()> {
    let text = State::new(String::new());
    let mut scene = Scene::new(move |_| {
        Column::new((
            Button::command(Command::SelectAll).key(1),
            TextEditor::new(text.binding()).key(2).autofocus(true),
        ))
    });
    show(&mut scene, 1)?;
    scene.edit(Edit::Preedit("kana"))?;
    assert!(show(&mut scene, 1)?.0.contains(&"kana".to_owned()));
    let r = scene.tree().bounds(scene.id(1).unwrap()).unwrap();
    scene.pointer(r.x + 5, r.y + 5, false, true)?;
    assert!(show(&mut scene, 1)?.0.contains(&"kana".to_owned()));
    // A press elsewhere ends it.
    let r = scene.tree().bounds(scene.id(2).unwrap()).unwrap();
    scene.pointer(r.x + 5, r.y + 5, false, true)?;
    assert!(!show(&mut scene, 1)?.0.contains(&"kana".to_owned()));
    Ok(())
}
#[test]
fn another_folder_opens_at_the_top() -> kami::Result<()> {
    // By keys, by the wheel, and by the wheel and a click on a row.
    for way in 0..3 {
        let folder = State::new(0_u64);
        let selected = State::new(vec![]);
        let (open, row) = (folder.clone(), selected.clone());
        let mut scene = Scene::new(move |_| {
            let folder = open.get();
            let name = |i| (folder * 100 + i, format!("Folder {folder} file {i}"));
            FileTree::new((1..=40).map(name).collect(), row.binding()).key(1)
        });
        show(&mut scene, 1)?;
        let id = scene.id(1).unwrap();
        scene.focus(id)?;
        if way == 0 {
            scene.key(UP, 0, false);
        } else {
            scene.wheel(20, 20, 20)?;
        }
        if way == 2 {
            scene.pointer(20, 20, false, true)?;
            scene.pointer(20, 20, false, false)?;
            assert_eq!(selected.get().len(), 1);
        }
        let drawn = show(&mut scene, 1)?.0;
        assert!(!drawn.contains(&"Folder 0 file 1".to_owned()), "{way}");
        folder.set(1);
        selected.set(vec![]);
        let drawn = show(&mut scene, 1)?.0;
        assert_eq!(scene.id(1), Some(id));
        assert!(drawn.contains(&"Folder 1 file 1".to_owned()), "{way}");
    }
    Ok(())
}
#[test]
fn a_menu_keeps_the_wheel_from_what_is_behind_it() -> kami::Result<()> {
    let mut scene = Scene::new(|_| {
        let rows = (0..50).map(|i| Text::new(format!("Row {i}")).key(10 + i));
        Scroll::new(rows.collect::<Vec<_>>())
            .key(2)
            .context_menu(|m| m.command(Command::Open))
            .on_command(Command::Open, |_| true, |_| {})
    });
    show(&mut scene, 1)?;
    scene.focus(scene.id(2).unwrap())?;
    assert!(scene.keyboard_menu());
    scene.wheel(20, 150, 3)?;
    show(&mut scene, 1)?;
    assert_eq!((top(&scene, 10), scene.menu_rows().len()), (0, 1));
    scene.dismiss();
    scene.wheel(20, 150, 3)?;
    show(&mut scene, 1)?;
    assert!(top(&scene, 10) < 0);
    scene.close();
    scene.wheel(20, 150, 3)
}
