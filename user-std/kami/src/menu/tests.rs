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

#[test]
fn translated_buttons_keep_focus_shortcuts_and_accessible_targets() -> Result<()> {
    use sumi_proto::screen::mods;
    use sumi_ui::semantics::{PRESS, Publisher, Role, Surface};

    let labels = [
        ("en", "save", "Save"),
        ("ar", "save", "حفظ التغييرات"),
        ("en", "cancel", "Cancel"),
        ("ar-EG", "cancel", "إلغاء"),
    ];
    let saves = Rc::new(Cell::new(0));
    let calls = saves.clone();
    let mut scene = Scene::new(move |env| {
        let save = calls.clone();
        let shortcut = calls.clone();
        Row::new((
            Button::new(env.locale.text("save", &labels), move || {
                save.set(save.get() + 1)
            })
            .key(10)
            .on_command(
                Command::Save,
                |_| true,
                move |_| shortcut.set(shortcut.get() + 1),
            ),
            Button::new(env.locale.text("cancel", &labels), || {
                panic!("wrong target")
            })
            .key(20),
        ))
    });
    let mut publisher = Publisher::new(Surface {
        session: 1,
        generation: 1,
        window: 1,
    });
    scene.update(480, 80, 2)?;
    let save = scene.id(10).unwrap();
    let cancel = scene.id(20).unwrap();
    let english = scene.tree().bounds(save).unwrap();
    assert!(english.x < scene.tree().bounds(cancel).unwrap().x);
    scene.key(0x2b, 0, false);
    assert_eq!(scene.focused(), Some(save));
    let first = publisher.publish(scene.tree()).unwrap();
    let node = first.nodes.iter().find(|n| n.label == "Save").unwrap();
    let old = first.request(node.id, PRESS).unwrap();

    let mut appearance = Appearance::new(1);
    appearance.update(1, 2, "locale=ar-EG").unwrap();
    scene.environment(appearance.snapshot());
    scene.update(480, 80, 2)?;
    assert_eq!(scene.id(10), Some(save));
    assert_eq!(scene.id(20), Some(cancel));
    assert_eq!(scene.focused(), Some(save));
    let right = scene.tree().bounds(save).unwrap();
    let left = scene.tree().bounds(cancel).unwrap();
    assert!(right.w > english.w);
    assert!(left.x + left.w as i32 <= right.x);
    let snapshot = publisher.publish(scene.tree()).unwrap();
    assert!(snapshot.validate(old).is_err());
    for (id, label, rect) in [(save, "حفظ التغييرات", right), (cancel, "إلغاء", left)]
    {
        let node = snapshot.nodes.iter().find(|n| n.label == label).unwrap();
        assert_eq!(node.role, Role::Button);
        assert_eq!(node.focused, id == save);
        assert!(snapshot.request(node.id, PRESS).is_ok());
        let b = node.bounds.unwrap();
        assert_eq!(
            (b.x as i32, b.y as i32, b.w, b.h),
            (rect.x, rect.y, rect.w, rect.h)
        );
        assert_eq!(scene.tree().hit(rect.x, rect.y), Some(id));
    }

    scene.key(0x2b, 0, false);
    assert_eq!(scene.focused(), Some(cancel));
    scene.key(0x2b, mods::SHIFT, false);
    assert_eq!(scene.focused(), Some(save));
    scene.key(0x16, mods::CTRL, false);
    assert_eq!(saves.get(), 1);
    scene.key(0x28, 0, false);
    assert_eq!(saves.get(), 2);
    click(&mut scene, right.x + 1, right.y + 1)?;
    assert_eq!(saves.get(), 3);
    Ok(())
}

#[test]
fn nested_keyboard_save_rechecks_access_before_dispatch_without_parent_fallback() -> Result<()> {
    use sumi_proto::screen::mods;
    // Access can change without rebuilding the scene or changing its focus.
    let allowed = Rc::new(Cell::new(true));
    let calls = Rc::new(Cell::new(0));
    let access = allowed.clone();
    let saves = calls.clone();
    let mut scene = Scene::new(move |_| {
        let access = access.clone();
        let saves = saves.clone();
        Row::new((
            Button::new("Document", || panic!("Enter leaked through the menu"))
                .key(1)
                .context_menu(|m| {
                    m.command(Command::Open)
                        .submenu("More", |m| m.submenu("File", |m| m.command(Command::Save)))
                })
                .on_command(
                    Command::Save,
                    move |_| access.get(),
                    move |_| saves.set(saves.get() + 1),
                ),
        ))
        .on_command(Command::Save, |_| true, |_| panic!("retargeted to parent"))
    });
    scene.update(160, 48, 2)?;
    let document = scene.id(1).unwrap();
    scene.focus(document)?;
    for (open, modifiers, revoke) in [(0x43, mods::SHIFT, true), (0x65, 0, false)] {
        allowed.set(true);
        scene.key(open, modifiers, false);
        assert!(scene.menu_rows()[1].focused);
        scene.key(0x4f, 0, false); // Right
        scene.key(0x4f, 0, false);
        assert_eq!(scene.menu_path(), ["More", "File"]);
        scene.key(0x29, 0, false); // Escape returns to the parent submenu.
        assert_eq!(scene.menu_path(), ["More"]);
        scene.key(0x28, 0, false);
        assert_eq!(scene.menu_path(), ["More", "File"]);
        let save = &scene.menu_rows()[0];
        assert!(save.focused && save.enabled);
        allowed.set(!revoke);
        scene.key(0x28, 0, true);
        assert_eq!(scene.menu_path(), ["More", "File"]);
        scene.key(0x28, 0, false);
        assert!(scene.menu_rows().is_empty());
        assert_eq!(scene.focused(), Some(document));
        assert_eq!(calls.get(), usize::from(!revoke));
    }
    Ok(())
}

#[test]
fn password_is_not_a_clipboard_or_history_binding() {
    let mut scene = Scene::new(|_| Password::new(10, "Password"));
    scene.update(300, 120, 1).unwrap();
    let id = scene.id(10).unwrap();
    scene.focus(id).unwrap();
    scene.edit(Edit::Insert("hidden")).unwrap();
    scene.edit(Edit::SelectAll).unwrap();
    assert_eq!(scene.selection(id), None);
    assert!(!scene.history.contains_key(&id));
    scene.environment(scene.env.clone());
    scene.update(300, 120, 1).unwrap();
    assert_eq!(scene.take_secret(id).unwrap(), "hidden");
    assert_eq!(scene.take_secret(id).unwrap(), "");
    scene.edit(Edit::Insert("discard")).unwrap();
    scene.change_document();
    assert_eq!(scene.take_secret(id).unwrap(), "");
}
#[test]
fn keyboard_choices_rebuild_and_open_menu() {
    let checked = State::new(false);
    let selected = State::new(1);
    let (a, b) = (checked.binding(), selected.binding());
    let mut scene = Scene::new(move |_| {
        Column::new((
            MenuBar::new(MenuBar::item("File", |m| m.command(Command::Open)).key(8)).grow(0),
            Checkbox::new("Backup", a.clone()).key(9),
            Radio::new("Text", 1, b.clone()),
            Radio::new("Binary", 2, b.clone()).key(10),
            Progress::new(40),
            Text::status("ok", Status::Ok),
        ))
    });
    scene.update(320, 300, 1).unwrap();
    scene.focus(scene.id(9).unwrap()).unwrap();
    scene.key(0x2c, 0, false);
    scene.update(320, 300, 1).unwrap();
    assert!(checked.get());
    scene.focus(scene.id(10).unwrap()).unwrap();
    scene.key(0x28, 0, false);
    scene.update(320, 300, 1).unwrap();
    assert_eq!(selected.get(), 2);
    scene.focus(scene.id(8).unwrap()).unwrap();
    scene.key(0x28, 0, false);
    assert!(scene.popup.is_some());
}

#[test]
fn menu_item_can_be_first_pointer_target() {
    let mut scene =
        Scene::new(|_| MenuBar::new(MenuBar::item("File", |m| m.command(Command::Open)).key(8)));
    scene.update(300, 120, 1).unwrap();
    assert_eq!(scene.focused(), None);
    let r = scene.tree.bounds(scene.id(8).unwrap()).unwrap();
    scene.pointer(r.x + 1, r.y + 1, false, true).unwrap();
    scene.pointer(r.x + 1, r.y + 1, false, false).unwrap();
    assert!(scene.popup.is_some());
}
