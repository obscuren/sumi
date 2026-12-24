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

mod describing {
    use super::*;
    use kami::{
        Drawn, Thing,
        semantics::{Node, Position, Role, Snapshot, Surface, state, text as printed},
    };
    const WINDOW: Surface = Surface {
        session: 1,
        generation: 2,
        window: 3,
    };
    fn describe(scene: &mut Scene) -> Snapshot {
        let s = scene.describe(WINDOW).unwrap();
        assert_eq!(s.check(), Ok(()));
        s
    }
    fn contents(scene: &mut Scene) -> String {
        printed("Print Shop", "Order", &describe(scene)).contents
    }
    /// The numbers in a description are its own, so a node is found as a reader finds it.
    fn node<'a>(s: &'a Snapshot, label: &str) -> &'a Node {
        s.nodes.iter().find(|n| n.label == label).unwrap()
    }
    fn part(s: &Snapshot) -> &Node {
        s.nodes
            .iter()
            .find(|n| n.states & state::PRIVATE != 0)
            .unwrap()
    }
    /// A window that was laid out, of what `build` makes.
    fn window(size: (u32, u32), build: impl Fn() -> View + 'static) -> Scene {
        let mut scene = Scene::new(move |_| build());
        scene.update(size.0, size.1, 1).unwrap();
        scene
    }
    fn thing(name: &str) -> Thing {
        Thing {
            kind: "order".into(),
            media: "text/x-order".into(),
            name: name.into(),
        }
    }

    #[test]
    fn every_element_describes_itself() {
        let page = State::new(1);
        let paid = State::new(true);
        let by = State::new(7);
        let name = State::new("North Paper".to_owned());
        let picked = State::new(vec![12]);
        let mut scene = window((400, 700), move || {
            let bar = MenuBar::new(MenuBar::item("File", |m| m.command(Command::Save)));
            let tabs = Row::new((
                Tab::new(1, "Order", page.binding()).pressed(page.get() == 1),
                Tab::new(2, "Notes", page.binding()).pressed(page.get() == 2),
            ));
            let texts = Column::new((
                Text::new("Order 1042").thing(thing("1042")),
                Text::status("Not paid", Status::Warn),
                TextEditor::new(name.binding())
                    .label("Name")
                    .required(true)
                    .read_only(true)
                    .describe("As it is on the invoice."),
                Password::new(9, "Portal password").required(true),
            ));
            let choices = Column::new((
                Checkbox::new("Send by mail", paid.binding()),
                Radio::new("Paper", 7, by.binding()),
                Radio::new("Card", 8, by.binding()),
                Progress::new(40).label("Printing").busy(true),
                Button::new("Send", || {}),
                Row::new((
                    Button::command(Command::Save),
                    Button::menu("More", |m| m.command(Command::Save)),
                )),
            ));
            let rows = vec![(11, "Ink".into()), (12, "Paper".into())];
            let lists = Split::new((
                Scroll::new(FileTree::new(rows, picked.binding()).label("Lines")).label("Page"),
                Dialog::new(Drawing::new("Weeks", |_, _| {}).shows(|| {
                    let part = |key, label: &str, value: &str| Drawn {
                        key,
                        label: label.into(),
                        value: Some(value.into()),
                        ..Drawn::default()
                    };
                    vec![
                        part(1, "Week 1", "€ 120"),
                        Drawn {
                            selected: true,
                            thing: Some(thing("1043")),
                            ..part(2, "Week 2", "€ 80")
                        },
                    ]
                })),
            ));
            Column::new((
                bar,
                tabs,
                texts,
                choices,
                lists,
                Column::new(Text::new("margin 41")).private(),
            ))
        });
        assert_eq!(
            contents(&mut scene),
            r#"contents:
  button "File"
  tab "Order", selected
  tab "Notes"
  text "Order 1042", "order" "1042", type "text/x-order"
  text "Not paid": "warning"
  field "Name": "North Paper", required, read only. "As it is on the invoice."
  password field "Portal password", required, content never told
  checkbox "Send by mail", on
  choice "Paper", on
  choice "Card", off
  progress "Printing": "40%", busy
  button "Send"
  button "Save"
  button "More"
  split
    scroll area "Page"
      list "Lines", 2 rows, rows 1 to 2 shown
        item "Ink", 1 of 2
        item "Paper", 2 of 2, selected
    dialog
      drawing "Weeks"
        item "Week 1": "€ 120"
        item "Week 2": "€ 80", "order" "1043", type "text/x-order", selected
  (private part)
"#
        );
    }
    #[test]
    fn a_checkbox_says_checked() {
        let paid = State::new(false);
        let mut scene = {
            let paid = paid.clone();
            window((300, 200), move || {
                Checkbox::new("Paid", paid.binding()).key(1)
            })
        };
        let id = scene.id(1).unwrap();
        scene.focus(id).unwrap();
        for on in [true, false] {
            scene.key(0x2c, 0, false);
            assert_eq!(paid.get(), on);
            // The app has not drawn it yet.
            let s = describe(&mut scene);
            let n = node(&s, "Paid");
            assert_eq!((n.role, n.states != 0), (Role::Checkbox, on));
            assert!(n.focused);
        }
    }
    #[test]
    fn a_held_down_button_and_the_open_tab_say_so() {
        let page = State::new(1);
        let mut scene = {
            let page = page.clone();
            window((300, 200), move || {
                Column::new((
                    Tab::new(1, "One", page.binding()),
                    Tab::new(2, "Two", page.binding()),
                    Button::new("Bold", || {}).pressed(true),
                ))
            })
        };
        page.set(2);
        let s = describe(&mut scene);
        let states = ["One", "Two", "Bold"].map(|label| {
            let n = node(&s, label);
            (n.role, n.states)
        });
        assert_eq!(
            states,
            [
                (Role::Tab, 0),
                (Role::Tab, state::SELECTED),
                (Role::Button, state::CHECKED)
            ]
        );
    }
    #[test]
    fn list_rows_are_described_with_their_selection() {
        let picked = State::new(vec![2_001, 2_900]);
        let mut scene = window((300, 100), move || {
            let rows = (0..1_000).map(|i| (2_000 + i, format!("Order {i}")));
            FileTree::new(rows.collect(), picked.binding()).label("Orders")
        });
        let s = describe(&mut scene);
        let list = node(&s, "Orders");
        assert_eq!(list.rows, Some(1_000));
        let rows: Vec<_> = s.nodes.iter().filter(|n| n.role == Role::Item).collect();
        assert!((3..10).contains(&rows.len()));
        for (i, n) in rows.iter().enumerate() {
            let i = i as u64;
            assert_eq!((n.id, n.parent), (list.id << 32 | (i + 1), Some(list.id)));
            assert_eq!(n.key, Some(2_000 + i));
            assert_eq!(
                n.position,
                Some(Position {
                    at: i + 1,
                    of: 1_000
                })
            );
            assert_eq!(n.states, if i == 1 { state::SELECTED } else { 0 });
        }
        // No row that is drawn is missing.
        let drawn = show(&mut scene, 1).unwrap().0;
        let labels: Vec<_> = describe(&mut scene)
            .nodes
            .iter()
            .filter(|n| n.role == Role::Item)
            .map(|n| n.label.clone())
            .collect();
        assert_eq!(drawn.len(), labels.len());
        assert_eq!(drawn, labels);
    }
    #[test]
    fn an_empty_list_has_0_rows() {
        let mut scene = window((300, 100), || {
            FileTree::new(vec![], State::new(vec![]).binding()).label("Orders")
        });
        assert_eq!(
            contents(&mut scene),
            "contents:\n  list \"Orders\", 0 rows\n"
        );
    }
    #[test]
    fn a_password_gives_no_value_length_or_change() {
        let mut scene = window((300, 200), || {
            Column::new((
                Password::new(1, "Portal password")
                    .describe("tulip")
                    .thing(thing("tulip"))
                    .busy(true)
                    .read_only(false),
                Button::new("Go", || {}),
            ))
        });
        let id = scene.id(1).unwrap();
        scene.focus(id).unwrap();
        let before = describe(&mut scene);
        let n = node(&before, "Portal password");
        assert!(n.focused && n.bounds.is_some());
        assert_eq!((n.label.as_str(), n.states), ("Portal password", 0));
        for edit in [
            Edit::Insert("tulip-7731"),
            Edit::SelectAll,
            Edit::Preedit("x"),
            Edit::Move(Direction::Home, true),
            Edit::Insert(""),
        ] {
            scene.edit(edit).unwrap();
            assert_eq!(describe(&mut scene), before);
        }
        // It would be too long to be given.
        scene.edit(Edit::SelectAll).unwrap();
        scene.edit(Edit::Insert(&"x".repeat(4_096))).unwrap();
        assert_eq!(describe(&mut scene), before);
    }
    /// A private part of a fixed size, or as large as what is in it, between two buttons.
    fn with_private(fixed: bool) -> (Scene, State<u8>) {
        let what = State::new(0);
        let now = what.clone();
        let scene = window((400, 600), move || {
            let secret = State::new("margin 41".to_owned());
            let inside = match now.get() {
                0 => vec![],
                1 => vec![
                    Text::new("margin 41").key(20),
                    TextEditor::new(secret.binding()).key(21).autofocus(true),
                ],
                2 => vec![
                    Column::new((
                        Password::new(22, "Pin").autofocus(true),
                        Progress::new(41).busy(true),
                    )),
                    FileTree::new(vec![(1, "margin".into())], State::new(vec![1]).binding()),
                ],
                _ => (0..300)
                    .map(|i| Text::new(format!("margin {i}")).describe("x".repeat(500)))
                    .chain([Drawing::new("margins", |_, _| {})
                        .on_key(|_, _, _| true)
                        .shows(|| panic!("nobody may ask"))])
                    .collect(),
            };
            let inside = Scroll::new(inside).padding(now.get().into());
            let part = if fixed {
                Split::at((inside.key(5), Text::new("41")), State::new(500).binding())
            } else {
                Column::new((inside.key(5), Text::new("a\u{e9}".repeat(now.get().into()))))
            };
            Column::new((
                Button::new("Save", || {}).key(1),
                part.key(2)
                    .label("margins")
                    .describe("margin 41")
                    .required(true)
                    .busy(true)
                    .thing(thing("margin 41"))
                    .private(),
                Button::new("Print", || {}).key(3),
            ))
        });
        (scene, what)
    }
    #[test]
    fn a_private_part_gives_its_role_only() {
        let (mut scene, what) = with_private(true);
        for i in 0..4 {
            what.set(i);
            let s = describe(&mut scene);
            assert_eq!(s.nodes.len(), 5);
            let n = part(&s);
            assert_eq!(*n, Node::private(n.id, n.parent, Role::Split));
            assert!(!s.cut_short);
        }
    }
    #[test]
    fn changing_a_private_part_changes_nothing() {
        let (mut scene, what) = with_private(true);
        let before = describe(&mut scene);
        for i in [1, 2, 3, 0, 2, 1] {
            what.set(i);
            assert_eq!(describe(&mut scene), before, "{i}");
            if i == 1 {
                scene.focus(scene.id(21).unwrap()).unwrap();
                scene.edit(Edit::Insert("42")).unwrap();
                assert_eq!(describe(&mut scene), before);
                scene.edit(Edit::SelectAll).unwrap();
                assert_eq!(describe(&mut scene), before);
            }
        }
        // With another size its neighbours move, and the text says the same as long as they are
        // on screen.
        let (mut scene, what) = with_private(false);
        let before = contents(&mut scene);
        assert_eq!(
            before,
            "contents:\n  button \"Save\"\n  (private part)\n  button \"Print\"\n"
        );
        for i in [1, 2, 3, 0] {
            what.set(i);
            assert_eq!(contents(&mut scene), before, "{i}");
        }
    }
    /// The numbers in a description count up. They must not count what is private.
    #[test]
    fn no_id_tells_how_much_is_private() {
        let ids = |s: &Snapshot| s.nodes.iter().map(|n| n.id).collect::<Vec<_>>();
        let told = |many: u64, more: u64| {
            let (count, late) = (State::new(many), State::new(false));
            let open = State::new(false);
            let (n, shown, now) = (count.clone(), late.clone(), open.clone());
            let mut scene = window((300, 300), move || {
                let texts = (0..n.get()).map(|i| Text::new("x").key(100 * n.get() + i));
                let inside = Row::new(Column::new(texts.collect::<Vec<_>>()));
                let mut all = vec![
                    Column::new(if now.get() {
                        Row::new(Text::new("Sums"))
                    } else {
                        inside.private()
                    }),
                    Button::new("Save", || {}),
                ];
                if shown.get() {
                    all.push(Button::new("Print", || {}));
                }
                Column::new(all)
            });
            let first = ids(&describe(&mut scene));
            count.set(more);
            describe(&mut scene);
            late.set(true);
            let second = ids(&describe(&mut scene));
            open.set(true);
            (first, second, ids(&describe(&mut scene)))
        };
        let few = told(0, 1);
        assert_eq!((few.0.len(), few.1.len(), few.2.len()), (5, 6, 7));
        assert_eq!(told(40, 3), few);
    }
    /// The part itself may be another element: another kind, another record in it or another key.
    #[test]
    fn a_private_part_does_not_tell_that_it_is_another() {
        let (a, b) = (State::new("a".to_owned()), State::new("b".to_owned()));
        let states: [Box<dyn Fn(bool) -> View>; 3] = [
            Box::new(|other| Text::status("Paid", if other { Status::Error } else { Status::Ok })),
            Box::new(move |other| TextEditor::new(if other { &b } else { &a }.binding())),
            Box::new(|other| Text::new("x").key(if other { 51 } else { 50 })),
        ];
        for (i, part) in states.into_iter().map(std::rc::Rc::new).enumerate() {
            let told = |change: bool| {
                let (other, late) = (State::new(false), State::new(false));
                let (now, shown, part) = (other.clone(), late.clone(), part.clone());
                let mut scene = window((300, 300), move || {
                    let mut all = vec![
                        part(now.get()).private(),
                        Text::new("Sum").private(),
                        Button::new("Save", || {}),
                    ];
                    if shown.get() {
                        all.push(Button::new("Print", || {}));
                    }
                    Column::new(all)
                });
                let first = describe(&mut scene);
                other.set(change);
                assert_eq!(describe(&mut scene), first, "{i}");
                late.set(true);
                describe(&mut scene)
            };
            assert_eq!(told(true), told(false), "{i}");
        }
        // Also if it is the whole window.
        let other = State::new(false);
        let now = other.clone();
        let mut scene = window((300, 300), move || {
            let kind = if now.get() { Status::Error } else { Status::Ok };
            Text::status("Paid", kind).private()
        });
        let first = describe(&mut scene);
        assert_eq!(first.nodes.len(), 2);
        other.set(true);
        assert_eq!(describe(&mut scene), first);
    }
    /// All that a person sees of a window: the picture, whether it is painted again, and the
    /// element with the focus.
    fn seen(scene: &mut Scene) -> (bool, Vec<u32>, Option<u64>) {
        let again = scene.update(360, 200, 1).unwrap();
        let mut pixels = vec![0; 360 * 200];
        let format = sumi_gfx::Format::Opaque;
        let mut c = kami::Canvas::new(&mut pixels, 360, 200, 360, 1, format).unwrap();
        scene.paint(&mut c, true).unwrap();
        let key = (1..10).find(|key| scene.id(*key).is_some_and(|id| Some(id) == scene.focused()));
        (again, pixels, key)
    }
    #[test]
    fn a_window_works_the_same_with_a_private_part() {
        // Which part has the focus at first: a drawing, or the one that asks for it.
        for (drawings, first) in [(true, 1), (false, 2)] {
            let build = |private: bool| {
                let texts = [1, 2, 3].map(|_| State::new("a".to_owned()));
                Scene::new(move |_| {
                    let field = |i: u64| {
                        let text = texts[i as usize - 2].binding();
                        TextEditor::new(text).key(i).autofocus(!drawings && i < 4)
                    };
                    let drawing = |i: u64| {
                        Drawing::new("Sums", |r, c| c.fill(r, kami::Color::rgba(9, 9, 9, 255)))
                            .key(i)
                            .on_key(|_, _, _| true)
                    };
                    let rows = (0..30).map(|i| Text::new(format!("Row {i}")));
                    let one = Column::new((drawing(1), field(2)));
                    Column::new((
                        if private { one.private() } else { one },
                        field(3),
                        drawing(5),
                        Scroll::new(rows.collect::<Vec<_>>()).key(6),
                        field(4),
                    ))
                })
            };
            let (mut open, mut private) = (build(false), build(true));
            let start = seen(&mut open);
            assert_eq!(start.2, Some(first));
            assert!(seen(&mut private) == start);
            // Tab, Shift+Tab, letters, the wheel, clicks and undoing, in an order by chance.
            let mut n = 7_u32;
            for step in 0..300 {
                n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let (what, x, y) = (n >> 16 & 7, (n >> 8) as i32 % 360, (n >> 12) as i32 % 200);
                let (x, y) = (x.abs(), y.abs());
                for s in [&mut open, &mut private] {
                    match what {
                        0 => s.key(0x2b, 0, false),
                        1 => s.key(0x2b, sumi_proto::screen::mods::SHIFT, false),
                        2 | 3 => drop(s.edit(Edit::Insert("b"))),
                        4 => s.wheel(x, y, 1).unwrap(),
                        5 => {
                            s.pointer(x, y, false, true).unwrap();
                            s.pointer(x, y, false, false).unwrap()
                        }
                        6 => drop(s.invoke(Command::Undo)),
                        _ => {}
                    }
                }
                if step % 5 == 0 {
                    describe(&mut private);
                }
                assert!(seen(&mut open) == seen(&mut private), "{step}");
            }
        }
    }
    #[test]
    fn becoming_private_and_open_again_changes_nothing_in_the_window() {
        let (record, note) = (State::new("a".to_owned()), State::new(String::new()));
        let private = State::new(true);
        let (inside, other, now) = (record.clone(), note.clone(), private.clone());
        let mut scene = window((360, 200), move || {
            let rows = (0..50).map(|i| Text::new(format!("Row {i}")).key(10 + i));
            let part = Column::new((
                TextEditor::new(inside.binding()).key(1),
                Password::new(2, "Pin"),
                Scroll::new(rows.collect::<Vec<_>>()).key(3),
            ));
            Column::new((
                TextEditor::new(other.binding()).key(4),
                if now.get() { part.private() } else { part },
            ))
        });
        let ids = |scene: &Scene| [1, 2, 3, 4, 10, 59].map(|key| scene.id(key).unwrap());
        let first = ids(&scene);
        scene.focus(first[0]).unwrap();
        scene.edit(Edit::Insert("b")).unwrap();
        scene.focus(first[1]).unwrap();
        scene.edit(Edit::Insert("7731")).unwrap();
        show(&mut scene, 1).unwrap();
        let r = scene.tree().bounds(first[2]).unwrap();
        scene.wheel(r.x + 5, r.y + 5, 5).unwrap();
        show(&mut scene, 1).unwrap();
        let down = top(&scene, 10);
        assert!(down < 0);
        let ticket = scene.work();
        scene.focus(first[3]).unwrap();
        for i in 1..=4 {
            private.set(i % 2 == 0);
            scene.edit(Edit::Insert("n")).unwrap();
            if i > 2 {
                describe(&mut scene);
            }
            show(&mut scene, 1).unwrap();
            assert_eq!((ids(&scene), scene.focused()), (first, Some(first[3])));
            assert_eq!((note.get().len(), top(&scene, 10)), (i, down));
        }
        let done = std::cell::Cell::new(false);
        assert!(scene.complete(ticket, || done.set(true)) && done.get());
        scene.focus(first[0]).unwrap();
        scene.invoke(Command::Undo).unwrap();
        assert_eq!(record.get(), "a");
        assert_eq!(scene.take_secret(first[1]).unwrap(), "7731");
    }
    #[test]
    fn a_drawing_leaves_room_for_the_rest_of_the_window() {
        for (many, given) in [(256, 256), (257, 256), (6_000, 256)] {
            let mut scene = window((300, 200), move || {
                Column::new((
                    Drawing::new("Weeks", |_, _| {}).shows(move || {
                        let part = |key| Drawn {
                            key,
                            label: format!("Week {key}"),
                            ..Drawn::default()
                        };
                        (0..many).map(part).collect()
                    }),
                    Text::new("Total 41"),
                ))
            });
            let s = describe(&mut scene);
            let parts = s.nodes.iter().filter(|n| n.role == Role::Item);
            assert_eq!(parts.count(), given);
            assert_eq!(node(&s, "Total 41").role, Role::Text);
            assert_eq!(s.cut_short, many > 256);
        }
    }
    #[test]
    fn a_scene_that_was_never_painted_describes_itself() {
        let name = State::new("a".to_owned());
        let value = name.clone();
        let mut scene = window((300, 200), move || Text::new(value.get()));
        assert_eq!(contents(&mut scene), "contents:\n  text \"a\"\n");
        // Also what changed since, and the next picture still knows that it has to be drawn.
        assert!(!scene.update(300, 200, 1).unwrap());
        name.set("b".into());
        assert_eq!(contents(&mut scene), "contents:\n  text \"b\"\n");
        assert!(scene.update(300, 200, 1).unwrap());
        assert!(!scene.update(300, 200, 1).unwrap());
        describe(&mut scene);
        assert!(!scene.update(300, 200, 1).unwrap());
        scene.close();
        assert!(matches!(scene.describe(WINDOW), Err(kami::Error::NoWindow)));
    }
    #[test]
    fn a_window_without_a_size_has_no_description() {
        let mut scene = Scene::new(|_| {
            let rows = (0..50).map(|i| Text::new(format!("Row {i}")));
            Column::new((
                Button::new("Save", || {}),
                Scroll::new(rows.collect::<Vec<_>>()).key(1).autofocus(true),
            ))
        });
        assert!(matches!(scene.describe(WINDOW), Err(kami::Error::NoWindow)));
        assert!(scene.update(300, 200, 1).unwrap());
        assert_eq!(scene.focused(), scene.id(1));
        assert_eq!(node(&describe(&mut scene), "Save").role, Role::Button);
    }
    #[test]
    fn nothing_is_described_unasked() {
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let title = State::new(0);
        let (count, now) = (asked.clone(), title.clone());
        let mut scene = Scene::new(move |_| {
            let count = count.clone();
            Column::new((
                Text::new(now.get().to_string()),
                Drawing::new("Weeks", |_, _| {}).shows(move || {
                    count.set(count.get() + 1);
                    vec![Drawn::default()]
                }),
            ))
        });
        for i in 0..100 {
            title.set(i);
            show(&mut scene, 1).unwrap();
        }
        assert_eq!(asked.get(), 0);
        assert_eq!(describe(&mut scene).nodes.len(), 5);
        assert_eq!(asked.get(), 1);
    }
    #[test]
    fn what_a_part_shows_is_only_for_a_drawing() {
        let mut scene = window((300, 200), || {
            Button::new("Save", || {}).shows(|| panic!("a button shows its label"))
        });
        assert_eq!(contents(&mut scene), "contents:\n  button \"Save\"\n");
    }
}
