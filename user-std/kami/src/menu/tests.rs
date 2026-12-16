use super::*;

fn fixture() -> (Scene, Rc<Cell<usize>>) {
    let count = Rc::new(Cell::new(0));
    let calls = count.clone();
    let scene = Scene::new(move |_| {
        let calls = calls.clone();
        Button::new("Actions", || {})
            .key(1)
            .context_menu(|m| {
                m.command(Command::Open)
                    .command(Command::Save)
                    .submenu("More", |m| {
                        m.submenu("é".repeat(128), |m| m.checked(Command::Open, true))
                    })
                    .command(Command::Find)
            })
            .on_command(Command::Open, |_| true, move |_| calls.set(calls.get() + 1))
            .on_command(Command::Find, |_| true, |_| {})
    });
    (scene, count)
}

fn click(scene: &mut Scene, x: i32, y: i32) -> Result<()> {
    for down in [true, false] {
        scene.pointer(x, y, false, down)?;
    }
    Ok(())
}

#[test]
fn m4_pointer_reaches_hidden_rows_and_returns_from_submenus() -> Result<()> {
    for scale in [1, 2] {
        let (mut scene, count) = fixture();
        scene.update(150, 48, scale)?;
        let id = scene.id(1).unwrap();
        scene.focus(id)?;
        assert!(scene.keyboard_menu());
        click(&mut scene, 140, 36)?;
        assert!(scene.menu_rows()[2].focused);
        click(&mut scene, 20, 36)?;
        assert_eq!(scene.menu_path(), ["More"]);
        assert_eq!(scene.menu_rows()[0].label, "é".repeat(128));
        let (w, h) = (150 * scale as u32, 48 * scale as u32);
        let mut pixels = vec![0; (w * h) as usize];
        let mut canvas = Canvas::new(
            &mut pixels,
            w,
            h,
            w as usize,
            scale,
            sumi_gfx::Format::Opaque,
        )
        .unwrap();
        scene.paint(&mut canvas, true)?;
        assert!(pixels.iter().any(|&p| p != 0));
        click(&mut scene, 20, 36)?;
        assert!(scene.menu_rows()[0].checked);
        assert_eq!(scene.menu_path().len(), 2);
        click(&mut scene, 140, 36)?;
        click(&mut scene, 140, 36)?;
        assert!(scene.menu_rows()[2].focused);
        click(&mut scene, 140, 10)?;
        click(&mut scene, 20, 10)?;
        assert_eq!(count.get(), 1);
        assert_eq!(scene.focused(), Some(id));
    }
    Ok(())
}

#[test]
fn m4_clamps_all_edges_and_never_activates_a_partial_row() -> Result<()> {
    for scale in [1, 2] {
        let (mut scene, _) = fixture();
        scene.update(320, 180, scale)?;
        let id = scene.id(1).unwrap();
        for x in [-1, 319] {
            for y in [-1, 179] {
                assert!(scene.open(id, None, (x, y)));
                let p = scene.popup.as_ref().unwrap();
                assert_eq!(
                    p.geometry(),
                    Rect::new(x.clamp(0, 100), y.clamp(0, 84), 220, 96)
                );
            }
        }
        scene.update(320, 73, scale)?;
        assert!(scene.open(id, None, (0, 0)));
        assert!(scene.popup.as_ref().unwrap().hit(0, 72).is_none());
    }
    Ok(())
}

#[test]
fn m5_mixed_button_release_cancel_and_resize_disarm_pending_press() -> Result<()> {
    let (mut scene, count) = fixture();
    scene.update(150, 48, 1)?;
    scene.focus(scene.id(1).unwrap())?;
    assert!(scene.keyboard_menu());
    scene.pointer(20, 10, false, true)?;
    scene.pointer(20, 10, true, false)?;
    scene.pointer(20, 10, false, false)?;
    assert_eq!(count.get(), 0);
    for resize in [false, true] {
        scene.pointer(20, 10, false, true)?;
        if resize {
            scene.update(151, 48, 1)?;
        } else {
            scene.cancel();
        }
        scene.pointer(20, 10, false, false)?;
        assert!(scene.menu_rows().is_empty());
        assert_eq!(count.get(), 0);
        assert!(scene.keyboard_menu());
    }
    Ok(())
}

#[test]
fn m2_type_ahead_cycles_and_restarts_without_focusing_disabled_commands() -> Result<()> {
    let mut scene = Scene::new(|_| {
        Button::new("Menu", || {}).key(1).context_menu(|m| {
            m.command(Command::Save)
                .submenu("Sharing", |m| m.command(Command::Open))
                .submenu("Search", |m| m.command(Command::Find))
                .submenu("More", |m| m.command(Command::Close))
        })
    });
    scene.update(300, 120, 1)?;
    scene.focus(scene.id(1).unwrap())?;
    assert!(scene.keyboard_menu());
    for (c, i) in [('s', 1), ('S', 2), ('e', 2), ('m', 3)] {
        scene.menu_key(MenuKey::Type(c)).unwrap();
        assert!(scene.menu_rows()[i].focused);
    }
    Ok(())
}

#[test]
fn m3_revalidation_that_invalidates_origin_cannot_dispatch() -> Result<()> {
    let text = State::new("old".to_owned());
    let change = Rc::new(Cell::new(false));
    let pending = change.clone();
    let mut scene = Scene::new(move |_| {
        let pending = pending.clone();
        let value = text.clone();
        Button::new(text.get(), || {})
            .key(1)
            .context_menu(|m| m.command(Command::Open))
            .on_command(
                Command::Open,
                move |_| {
                    if pending.get() {
                        value.set("new".to_owned())
                    }
                    true
                },
                |_| panic!("stale command executed"),
            )
    });
    scene.update(300, 120, 1)?;
    scene.focus(scene.id(1).unwrap())?;
    assert!(scene.keyboard_menu());
    change.set(true);
    assert_eq!(scene.menu_key(MenuKey::Enter), Err(Reject::Stale));
    assert!(scene.menu_rows().is_empty());
    Ok(())
}
