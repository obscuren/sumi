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
