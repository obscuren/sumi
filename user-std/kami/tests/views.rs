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
