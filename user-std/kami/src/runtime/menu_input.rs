use super::*;
use sumi_proto::{
    screen::mods,
    window::{CANCEL_TEXT, COMMIT_TEXT, Edit as WireEdit, KEY, LocalInput, PREEDIT},
};

fn key(code: u16) -> LocalInput {
    LocalInput {
        time_ns: 1,
        kind: KEY,
        code,
        value: 1,
        mods: 0,
        position: None,
    }
}

fn edit(index: u8, kind: u8, text: &str) -> WireEdit {
    WireEdit {
        index,
        kind,
        text: text.into(),
    }
}

fn fixture() -> Result<Scene> {
    let mut scene = Scene::new(|_| {
        Drawing::new("Editor", |_, _| {})
            .on_text(|_| panic!("popup leaked text to the editor"))
            .context_menu(|m| {
                ["Alpha", "Écrire", "Éditer", "Zoom"]
                    .into_iter()
                    .fold(m, |menu, label| {
                        menu.submenu(label, |m| m.command(Command::Open))
                    })
            })
    });
    scene.update(300, 200, 1)?;
    assert!(scene.keyboard_menu());
    Ok(scene)
}

#[test]
fn popup_uses_committed_layout_once_in_event_order() -> Result<()> {
    let mut scene = fixture()?;
    // The Y key produces Z on another layout. A dead key can commit
    // multiple scalars in one edit. Enter opens the matched submenu.
    scene.dispatch_input(vec![key(28)], vec![edit(0, COMMIT_TEXT, "z")])?;
    assert!(scene.menu_rows()[3].focused);
    // A duplicate É would cycle to the next matching row.
    scene.dispatch_input(vec![key(4)], vec![edit(0, COMMIT_TEXT, "É")])?;
    assert!(scene.menu_rows()[1].focused);
    scene.dispatch_input(
        vec![key(0x4a), key(4), key(0x28)],
        vec![edit(1, COMMIT_TEXT, "Éd")],
    )?;
    assert_eq!(scene.menu_path(), ["Éditer"]);
    scene.dispatch_input(vec![key(0x29), key(0x29)], vec![])?;
    assert!(scene.menu_rows().is_empty());
    Ok(())
}

#[test]
fn popup_consumes_composition_and_ignores_modified_physical_letters() -> Result<()> {
    let mut scene = fixture()?;
    scene.dispatch_input(
        vec![key(29), key(0x29)],
        vec![edit(0, PREEDIT, "z"), edit(1, CANCEL_TEXT, "")],
    )?;
    assert!(scene.menu_rows().first().is_some_and(|row| row.focused));
    scene.dispatch_input(
        vec![LocalInput {
            mods: mods::CTRL,
            ..key(29)
        }],
        vec![],
    )?;
    assert!(scene.menu_rows().first().is_some_and(|row| row.focused));
    // Physical input remains supported for batches without edits.
    scene.dispatch_input(vec![key(29)], vec![])?;
    assert!(scene.menu_rows()[3].focused);
    Ok(())
}

#[test]
fn popup_switches_text_owner_and_resets_pending_accents() -> Result<()> {
    use TextMode::*;
    let mut scene = fixture()?;
    assert_eq!(TextMode::wanted(&scene), Menu);
    assert_eq!(Responder.next(Menu), Some(Off));
    assert_eq!(Off.next(Menu), Some(Menu));
    assert_eq!(Menu.next(Menu), None);
    scene.dispatch_input(vec![key(0x29)], vec![])?;
    assert_eq!(TextMode::wanted(&scene), Responder);
    assert_eq!(Menu.next(Responder), Some(Off));
    assert_eq!(Off.next(Responder), Some(Responder));

    let mut plain = Scene::new(|_| {
        Drawing::new("Plain", |_, _| {})
            .on_key(|_, _, _| false)
            .context_menu(|m| m.submenu("More", |m| m.command(Command::Open)))
    });
    plain.update(300, 200, 1)?;
    assert_eq!(TextMode::wanted(&plain), Off);
    assert!(plain.keyboard_menu());
    assert_eq!(TextMode::wanted(&plain), Menu);
    plain.dispatch_input(vec![key(0x29)], vec![])?;
    assert_eq!(TextMode::wanted(&plain), Off);
    Ok(())
}

#[test]
fn popup_dismissal_returns_the_next_batched_edit_to_the_editor() -> Result<()> {
    for enter in [false, true] {
        let output = Rc::new(std::cell::RefCell::new(String::new()));
        let log = output.clone();
        let mut scene = Scene::new(move |_| {
            let text = log.clone();
            let command = log.clone();
            Drawing::new("Editor", |_, _| {})
                .on_text(move |s| text.borrow_mut().push_str(s))
                .context_menu(|m| m.command(Command::Open))
                .on_command(
                    Command::Open,
                    |_| true,
                    move |_| command.borrow_mut().push('|'),
                )
        });
        scene.update(300, 200, 1)?;
        assert!(scene.keyboard_menu());
        let mut events = vec![LocalInput {
            mods: mods::ALT,
            ..key(0x34)
        }];
        if enter {
            events.push(key(0x28));
        } else {
            for value in [1, 0] {
                events.push(LocalInput {
                    kind: sumi_proto::window::BUTTON,
                    position: Some((299, 1)),
                    value,
                    ..key(1)
                });
            }
        }
        let index = events.len() as u8;
        events.push(key(8));
        scene.dispatch_input(
            events,
            vec![edit(0, PREEDIT, "´"), edit(index, COMMIT_TEXT, "e")],
        )?;
        assert!(scene.menu_rows().is_empty());
        assert_eq!(&*output.borrow(), if enter { "|e" } else { "e" });
    }
    Ok(())
}

#[test]
fn enter_clears_visible_preedit_before_backspace_edits_committed_text() -> Result<()> {
    let value = State::new(String::new());
    let field = value.clone();
    let mut scene = Scene::new(move |_| TextEditor::new(field.binding()).key(1));
    scene.update(300, 200, 1)?;
    let id = scene.id(1).unwrap();
    scene.focus(id)?;
    scene.dispatch_input(vec![key(4)], vec![edit(0, COMMIT_TEXT, "a")])?;
    let caret = scene.tree.caret_x(id, &scene.env).unwrap();
    scene.dispatch_input(
        vec![LocalInput {
            mods: mods::ALT,
            ..key(0x34)
        }],
        vec![edit(0, PREEDIT, "´")],
    )?;
    assert!(scene.tree.caret_x(id, &scene.env).unwrap() > caret);
    scene.dispatch_input(vec![key(0x28)], vec![])?;
    assert_eq!(scene.tree.caret_x(id, &scene.env), Some(caret));
    assert_eq!(value.get(), "a");
    scene.dispatch_input(vec![key(0x2a)], vec![])?;
    assert_eq!(value.get(), "");
    Ok(())
}

fn popup_button(value: i32) -> LocalInput {
    LocalInput {
        kind: sumi_proto::window::BUTTON,
        position: Some((10, 10)),
        value,
        ..key(1)
    }
}

#[test]
fn m3_popup_rechecks_access_on_enter_and_pointer_release() -> Result<()> {
    let allowed = Rc::new(Cell::new(true));
    let calls = Rc::new(Cell::new(0));
    let permit = allowed.clone();
    let hits = calls.clone();
    let mut scene = Scene::new(move |_| {
        let permit = permit.clone();
        let hits = hits.clone();
        Column::new(
            Button::new("Target", || panic!("input leaked to button"))
                .key(1)
                .context_menu(|m| m.command(Command::Open))
                .on_command(
                    Command::Open,
                    move |_| permit.get(),
                    move |_| hits.set(hits.get() + 1),
                ),
        )
        .on_command(
            Command::Open,
            |_| panic!("disabled command fell through to parent"),
            |_| panic!("parent ran"),
        )
    });
    // Clamp the single row over the button.
    scene.update(220, 24, 1)?;
    scene.focus(scene.id(1).unwrap())?;
    for pointer in [false, true] {
        for revoke in [true, false] {
            allowed.set(true);
            scene.dispatch_input(vec![key(0x65)], vec![])?;
            assert!(scene.menu_rows()[0].enabled);
            let activate = if pointer {
                scene.dispatch_input(vec![popup_button(1)], vec![])?;
                popup_button(0)
            } else {
                key(0x28)
            };
            let before = calls.get();
            allowed.set(!revoke);
            scene.dispatch_input(vec![activate], vec![])?;
            assert!(scene.menu_rows().is_empty());
            assert_eq!(calls.get(), before + usize::from(!revoke));
        }
    }
    Ok(())
}

#[test]
fn m5_reset_and_close_disarm_popup_before_late_input() -> Result<()> {
    for close in [false, true] {
        let mut scene = Scene::new(|_| {
            Button::new("Target", || panic!("input leaked to button"))
                .key(1)
                .context_menu(|m| m.command(Command::Open))
                .on_command(Command::Open, |_| true, |_| panic!("stale popup ran"))
        });
        scene.update(220, 24, 1)?;
        scene.focus(scene.id(1).unwrap())?;
        scene.dispatch_input(vec![key(0x65), popup_button(1)], vec![])?;
        assert!(scene.menu_rows()[0].enabled);
        if close {
            scene.close();
        } else {
            // Focus loss/reset during lock or protected takeover.
            scene.cancel();
        }
        assert!(scene.menu_rows().is_empty());
        let repeat = LocalInput {
            value: 2,
            ..key(0x28)
        };
        let release = LocalInput {
            value: 0,
            ..key(0x28)
        };
        scene.dispatch_input(vec![popup_button(0), repeat, release], vec![])?;
        if close {
            scene.dispatch_input(vec![key(0x65), key(0x28)], vec![])?;
            assert!(scene.menu_rows().is_empty());
        }
    }
    Ok(())
}
