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
