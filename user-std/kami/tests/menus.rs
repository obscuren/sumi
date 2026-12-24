use kami::{Reject, Shortcut, prelude::*};
use std::{cell::Cell, rc::Rc};
use sumi_proto::screen::mods;
fn right(scene: &mut Scene, x: i32, y: i32) {
    scene.pointer(x, y, true, true).unwrap();
    scene.pointer(x, y, true, false).unwrap();
}
#[test]
fn m1_editor_selection_drag_and_readonly() -> kami::Result<()> {
    let model = State::new("Hello World".to_owned());
    let mut s = Scene::new(move |_| TextEditor::new(model.binding()).key(8).read_only(true));
    s.update(320, 200, 1)?;
    let id = s.id(8).unwrap();
    s.focus(id)?;
    s.edit(Edit::SelectAll)?;
    let r = s.tree().bounds(id).unwrap();
    let (x, y) = (r.x + 12, r.y + 4);
    right(&mut s, x, y);
    assert_eq!(s.selection(id), Some("Hello World"));
    let rows = s.menu_rows();
    assert!(rows.iter().any(|r| r.label == "Copy" && r.enabled));
    assert!(rows.iter().any(|r| r.label == "Cut" && !r.enabled));
    s.dismiss();
    right(&mut s, r.x + r.w as i32 - 1, y);
    assert_eq!(s.selection(id), None);
    s.dismiss();
    s.pointer(x, y, true, true)?;
    s.motion(x + 20, y);
    s.pointer(x, y, true, false)?;
    assert!(s.menu_rows().is_empty());
    Ok(())
}
#[test]
fn m1_tree_and_inactive_tab_address_the_clicked_item() -> kami::Result<()> {
    let selected = State::new(vec![10, 20]);
    let active = State::new(1);
    let item = State::new(None);
    let (sel, tab, target) = (selected.clone(), active.clone(), item.clone());
    let mut s = Scene::new(move |_| {
        let a = target.clone();
        let b = target.clone();
        Column::new((
            Tab::new(2, "Second", tab.binding())
                .context_menu(Menu::standard_document)
                .on_command(Command::Close, |_| true, move |v| a.set(v)),
            FileTree::new(
                vec![(10, "A".into()), (20, "B".into()), (30, "C".into())],
                sel.binding(),
            )
            .key(7)
            .on_command(Command::Open, |_| true, move |v| b.set(v)),
        ))
    });
    s.update(400, 300, 1)?;
    let id = s.id(7).unwrap();
    s.focus(id)?;
    let r = s.tree().bounds(id).unwrap();
    for row in [20, 30] {
        let y = (r.y..r.y + r.h as i32)
            .find(|y| s.tree().row_at(id, r.x + 5, *y) == Some(row))
            .unwrap();
        right(&mut s, r.x + 5, y);
        s.menu_key(MenuKey::Enter).unwrap();
        assert_eq!(item.get(), Some(row));
        assert_eq!(
            selected.get(),
            if row == 20 { vec![10, 20] } else { vec![30] }
        );
    }
    let tab = s.tree().bounds(s.id(2).unwrap()).unwrap();
    right(&mut s, tab.x + 3, tab.y + 3);
    // Those that this tab does not take are there and grey.
    let rows = s
        .menu_rows()
        .into_iter()
        .map(|row| (row.label, row.enabled));
    let shown = [("Save", false), ("Close", true), ("Close Others", false)];
    assert!(rows.eq(shown.map(|(label, on)| (label.to_owned(), on))));
    s.menu_key(MenuKey::Enter).unwrap();
    assert_eq!(item.get(), Some(2));
    assert_eq!(active.get(), 1);
    assert_eq!(s.focused(), Some(id));
    Ok(())
}
/// Most tabs are pages of a window, which can be neither saved nor closed.
#[test]
fn a_tab_has_no_menu_of_its_own() -> kami::Result<()> {
    let mut s = Scene::new(|_| Tab::new(2, "Orders", State::new(2).binding()));
    s.update(400, 300, 1)?;
    let id = s.id(2).unwrap();
    let r = s.tree().bounds(id).unwrap();
    right(&mut s, r.x + 3, r.y + 3);
    assert!(s.menu_rows().is_empty());
    s.focus(id)?;
    assert!(!s.keyboard_menu());
    Ok(())
}
#[test]
fn m2_keyboard_access_and_single_invocation() -> kami::Result<()> {
    let count = State::new(0);
    let n = count.clone();
    let mut s = Scene::new(move |_| {
        let n = n.clone();
        Button::new("Actions", || {})
            .key(1)
            .context_menu(|m| {
                m.command(Command::Open).separator().submenu("More", |m| {
                    m.checked(Command::Find, true).command(Command::Save)
                })
            })
            .on_command(Command::Find, |_| true, move |_| n.set(n.get() + 1))
            .on_command(Command::Open, |_| true, |_| {})
    });
    s.update(260, 120, 2)?;
    let id = s.id(1).unwrap();
    s.focus(id)?;
    s.key(0x65, 0, false);
    assert!(s.menu_rows()[0].focused);
    s.key(0x51, 0, false);
    assert!(s.menu_rows()[1].submenu && s.menu_rows()[1].focused);
    s.key(0x4f, 0, false);
    assert!(s.menu_rows()[0].checked && !s.menu_rows()[1].enabled);
    s.key(0x29, 0, false);
    assert!(s.menu_rows()[1].submenu);
    s.key(0x29, 0, false);
    assert!(s.menu_rows().is_empty());
    s.key(0x43, mods::SHIFT, false);
    s.key(16, 0, false);
    s.key(0x4f, 0, false);
    s.key(0x28, 0, false);
    s.key(0x28, 0, true);
    assert_eq!(count.get(), 1);
    assert_eq!(s.focused(), Some(id));
    Ok(())
}
#[test]
fn m3_recheck_permission_and_selection_without_fallback() -> kami::Result<()> {
    let allowed = Rc::new(Cell::new(true));
    let hits = State::new(0);
    let selected = State::new(vec![10]);
    let (permit, count, sel) = (allowed.clone(), hits.clone(), selected.clone());
    let mut s = Scene::new(move |_| {
        let permit = permit.clone();
        let count = count.clone();
        Column::new(
            FileTree::new(
                vec![(10, "First".into()), (20, "Second".into())],
                sel.binding(),
            )
            .key(3)
            .on_command(
                Command::Open,
                move |_| permit.get(),
                move |_| count.set(count.get() + 1),
            ),
        )
        .on_command(
            Command::Open,
            |_| true,
            |_| panic!("disabled target fell through"),
        )
    });
    s.update(300, 160, 1)?;
    s.focus(s.id(3).unwrap())?;
    let key = Shortcut {
        key: 18,
        modifiers: mods::CTRL,
    };
    s.shortcut(key).unwrap();
    s.invoke(Command::Open).unwrap();
    assert!(s.keyboard_menu());
    allowed.set(false);
    assert_eq!(s.menu_key(MenuKey::Enter), Err(Reject::Disabled));
    assert_eq!(s.shortcut(key), Err(Reject::Disabled));
    assert_eq!(s.invoke(Command::Open), Err(Reject::Disabled));
    allowed.set(true);
    assert!(s.keyboard_menu());
    selected.set(vec![20]);
    assert_eq!(s.menu_key(MenuKey::Enter), Err(Reject::Stale));
    s.update(300, 160, 1)?;
    assert!(s.keyboard_menu());
    s.close();
    assert_eq!(s.menu_key(MenuKey::Enter), Err(Reject::Stale));
    assert_eq!(hits.get(), 2);
    Ok(())
}

#[test]
fn m3_toolbar_menu_bar_shortcut_and_popup_share_the_editor() -> kami::Result<()> {
    let text = State::new("Hello".to_owned());
    let mut scene = Scene::new(move |_| {
        Column::new((
            Button::command(Command::SelectAll).key(1),
            Button::menu("Edit", |m| m.command(Command::SelectAll)).key(2),
            TextEditor::new(text.binding()).key(3),
        ))
    });
    scene.update(400, 200, 1)?;
    let editor = scene.id(3).unwrap();
    scene.focus(editor)?;
    for source in 1..=4 {
        scene.edit(Edit::Move(Direction::End, false))?;
        assert_eq!(scene.selection(editor), None);
        match source {
            1 | 2 => {
                let r = scene.tree().bounds(scene.id(source).unwrap()).unwrap();
                for down in [true, false] {
                    scene.pointer(r.x + 2, r.y + 2, false, down)?;
                }
                if source == 2 {
                    scene.menu_key(MenuKey::Enter).unwrap();
                }
            }
            3 => scene.key(4, mods::CTRL, false),
            _ => {
                scene.keyboard_menu();
                scene.menu_key(MenuKey::End).unwrap();
                scene.menu_key(MenuKey::Enter).unwrap();
            }
        }
        assert_eq!(scene.focused(), Some(editor));
        assert_eq!(scene.selection(editor), Some("Hello"));
    }
    Ok(())
}

#[test]
fn editing_history_and_outside_click_are_local_to_the_window() -> kami::Result<()> {
    let model = State::new("One".to_owned());
    let field = model.clone();
    let mut scene = Scene::new(move |_| {
        Column::new((
            TextEditor::new(field.binding()).key(1),
            Button::new("Outside", || panic!("dismissal activated a button")).key(2),
        ))
    });
    scene.update(480, 240, 1)?;
    let id = scene.id(1).unwrap();
    scene.focus(id)?;
    scene.edit(Edit::SelectAll)?;
    scene.edit(Edit::Insert("Two"))?;
    scene.update(480, 240, 1)?;
    scene.invoke(Command::Undo).unwrap();
    assert_eq!(model.get(), "One");
    scene.update(480, 240, 1)?;
    scene.invoke(Command::Redo).unwrap();
    assert_eq!(model.get(), "Two");
    scene.update(480, 240, 1)?;
    assert!(scene.keyboard_menu());
    let button = scene.tree().bounds(scene.id(2).unwrap()).unwrap();
    for down in [true, false] {
        scene.pointer(button.x + button.w as i32 - 3, button.y + 2, false, down)?;
    }
    assert!(scene.menu_rows().is_empty());
    assert_eq!(scene.focused(), Some(id));
    Ok(())
}

#[test]
fn blank_strip_below_scrolled_menu_dismisses_without_selecting() -> kami::Result<()> {
    let model = State::new("Hello".to_owned());
    let mut scene = Scene::new(move |_| TextEditor::new(model.binding()).key(8));
    scene.update(320, 100, 1)?;
    let id = scene.id(8).unwrap();
    scene.focus(id)?;
    scene.key(0x65, 0, false);
    scene.menu_key(MenuKey::End).unwrap();
    let rows = scene.menu_rows();
    assert!(rows.len() > 4 && rows.last().unwrap().focused);
    // Four 24-pixel rows leave four blank pixels below the final command.
    scene.pointer(120, 98, false, true)?;
    scene.pointer(120, 98, false, false)?;
    assert!(scene.menu_rows().is_empty());
    assert_eq!(scene.selection(id), None);
    Ok(())
}
