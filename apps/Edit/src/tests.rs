use super::*;
fn launch() -> (Ui, Scene) {
    let ui = Ui::new();
    let build = ui.clone();
    let mut scene = Scene::new(move |env| build.view(env));
    for spec in specs() {
        scene.register(spec).unwrap();
    }
    scene.update(800, 600, 1).unwrap();
    (ui, scene)
}
#[test]
fn command_paths_use_the_focused_buffer_and_single_visible_surface() {
    let (ui, mut scene) = launch();
    let editor = scene.id(10001).unwrap();
    assert_eq!(scene.focused(), Some(editor));
    assert!(scene.tree().bounds(editor).unwrap().h > 300);
    scene.commit_text("first");
    scene.key(0x28, 0, false);
    scene.commit_text("日本語");
    scene.update(800, 600, 1).unwrap();
    assert_eq!(ui.model.borrow().buffer().text(), "first\n日本語");
    scene.key(29, mods::CTRL, false);
    scene.update(800, 600, 1).unwrap();
    assert_eq!(ui.model.borrow().buffer().text(), "first\n");
    scene.invoke(Command::Redo).unwrap();
    scene.update(800, 600, 1).unwrap();
    assert!(scene.keyboard_menu());
    assert!(
        scene
            .menu_rows()
            .iter()
            .any(|r| r.label == "Find" && r.enabled)
    );
    scene.dismiss();
    scene.invoke(Command::SelectAll).unwrap();
    scene.update(800, 600, 1).unwrap();
    scene.invoke(Command::Copy).unwrap();
    scene.update(800, 600, 1).unwrap();
    scene.key(17, mods::CTRL, false);
    scene.update(800, 600, 1).unwrap();
    assert_eq!(ui.model.borrow().tabs.keys().len(), 2);
    scene.invoke(Command::Paste).unwrap();
    scene.update(800, 600, 1).unwrap();
    assert_eq!(ui.model.borrow().buffer().text(), "first\n日本語");
    let mut pixels = vec![0; 800 * 600];
    let mut canvas =
        kami::Canvas::new(&mut pixels, 800, 600, 800, 1, sumi_gfx::Format::Opaque).unwrap();
    scene.paint(&mut canvas, true).unwrap();
    let r = scene.tree().bounds(scene.id(10002).unwrap()).unwrap();
    scene.pointer(r.x + 1, r.y + 1, false, true).unwrap();
    scene.pointer(r.x + 1, r.y + 1, false, false).unwrap();
    assert_eq!(ui.model.borrow().buffer().position(VIEW), (0, 0));
}

#[test]
fn reorder_find_and_dirty_close_are_bound_to_document_identity() {
    let mut w = Workspace::start();
    let first = w.active();
    let stable = w.tabs.key(0);
    w.input("red blue red");
    w.command(&Command::New).unwrap();
    w.reorder(false);
    assert_eq!(w.tabs.key(1), stable);
    w.switch(first).unwrap();
    w.find("red", None).unwrap();
    assert_eq!(w.buffer().selected(VIEW), "red");
    w.find("red", Some("green")).unwrap();
    assert_eq!(w.buffer().text(), "green blue green");
    assert!(!w.can_close());
    w.input("ignored");
    w.answer(Decision::Cancel).unwrap();
    assert_eq!(w.buffer().text(), "green blue green");
    w.command(&Command::Close).unwrap();
    w.answer(Decision::Save).unwrap();
    assert_eq!(w.panel, Panel::Save(true));
    assert!(w.save_copy("../escaped").is_err());
    assert!(w.buffer().dirty());
    w.command(&Command::Close).unwrap();
    w.answer(Decision::Discard).unwrap();
    assert!(w.can_close());
    assert_eq!(w.tabs.keys().len(), 1);
}

#[test]
fn bundle_and_private_folder_have_no_execution_commands() {
    let manifest = sumi::bundle::Manifest::parse(include_bytes!("../app.toml")).unwrap();
    assert_eq!(manifest.application.executable, "bin/Edit");
    assert_eq!(manifest.files.accepts, ["text/plain"]);
    assert!(manifest.actions.is_empty());
    assert!(manifest.permissions.essential.is_empty());
    let (ui, mut scene) = launch();
    ui.update(|w| {
        w.panel = Panel::Open;
        w.files = vec!["demo.project".into(), "demo.c".into()];
        Ok(())
    });
    scene.update(800, 600, 1).unwrap();
    assert!(scene.keyboard_menu());
    assert!(
        scene
            .menu_rows()
            .iter()
            .all(|r| !["Run", "Build"].contains(&r.label.as_str()))
    );
    assert!(scene.invoke(Command::Custom("edit.build".into())).is_err());
}

#[test]
fn keyboard_search_uses_the_field_and_restores_document_focus() {
    let (ui, mut scene) = launch();
    scene.commit_text("one\ntwo");
    scene.update(800, 600, 1).unwrap();
    scene.key(9, mods::CTRL, false);
    scene.update(800, 600, 1).unwrap();
    assert_ne!(scene.focused(), scene.id(10001));
    scene.commit_text("one");
    scene.key(0x28, 0, false);
    scene.update(800, 600, 1).unwrap();
    assert_eq!(ui.model.borrow().buffer().selected(VIEW), "one");
    scene.key(0x29, 0, false);
    scene.update(800, 600, 1).unwrap();
    assert_eq!(scene.focused(), scene.id(10001));
    scene.commit_text("three");
    assert_eq!(ui.model.borrow().buffer().text(), "three\ntwo");
}

#[test]
fn desktop_cut_only_removes_the_selection_that_was_published() {
    let (ui, mut scene) = launch();
    scene.commit_text("alpha");
    scene.update(800, 600, 1).unwrap();
    scene.invoke(Command::SelectAll).unwrap();
    let (revision, selection) = ui.selection().unwrap();
    assert_eq!(selection, "alpha");
    scene.commit_text("beta");
    scene.update(800, 600, 1).unwrap();
    scene.invoke(Command::SelectAll).unwrap();
    ui.finish_cut(revision);
    assert_eq!(ui.model.borrow().buffer().text(), "beta");
    ui.finish_cut(ui.selection().unwrap().0);
    assert!(ui.model.borrow().buffer().text().is_empty());
}

#[test]
fn keyboard_tab_switch_and_reorder_keep_separate_selections() {
    let (ui, mut scene) = launch();
    scene.commit_text("first");
    scene.update(800, 600, 1).unwrap();
    scene.invoke(Command::SelectAll).unwrap();
    scene.update(800, 600, 1).unwrap();
    scene.invoke(Command::New).unwrap();
    scene.update(800, 600, 1).unwrap();
    scene.commit_text("second");
    scene.key(0x4b, mods::CTRL | mods::SHIFT, false);
    scene.update(800, 600, 1).unwrap();
    assert_eq!(ui.model.borrow().tabs.key(0), 2);
    scene.key(0x4e, mods::CTRL, false);
    scene.update(800, 600, 1).unwrap();
    assert_eq!(ui.model.borrow().buffer().selected(VIEW), "first");
    assert_eq!(scene.focused(), scene.id(10001));
}

#[cfg(unix)]
fn incoming(path: &str) -> sumi::document::selected::Selected {
    sumi::document::selected::Selected::read(std::fs::File::open(path).unwrap()).unwrap()
}

#[cfg(unix)]
#[test]
fn cold_external_open_replaces_only_the_pristine_initial_tab() {
    let mut w = Workspace::start();
    w.selected(incoming("app.toml")).unwrap();
    let first = w.active();
    assert_eq!(w.tabs.keys(), &[first]);
    assert_eq!(w.buffer().text(), include_str!("../app.toml"));
    assert!(w.docs.file(first).unwrap().is_selected());
    w.input("changed ");
    w.selected(incoming("Cargo.toml")).unwrap();
    assert_ne!(w.active(), first);
    w.selected(incoming("app.toml")).unwrap();
    assert_eq!(w.active(), first);
    assert_eq!(w.tabs.keys().len(), 2);
    assert!(w.buffer().text().starts_with("changed "));
    assert!(w.buffer().dirty());
    w.command(&Command::Save).unwrap();
    assert_eq!(w.panel, Panel::Save(false));
    assert_eq!(
        w.selected(incoming("Cargo.toml")),
        Err(sumi::document::Error::Busy)
    );
    w.command(&Command::Close).unwrap();
    w.answer(Decision::Save).unwrap();
    assert_eq!(w.panel, Panel::Save(true));
    assert!(w.buffer().dirty());
}

#[cfg(unix)]
#[test]
fn late_open_keeps_an_edited_untitled_tab_even_after_undo() {
    let mut w = Workspace::start();
    let original = w.active();
    w.input("draft");
    w.command(&Command::Undo).unwrap();
    w.selected(incoming("app.toml")).unwrap();
    assert_eq!(w.tabs.keys().len(), 2);
    w.switch(original).unwrap();
    w.command(&Command::Redo).unwrap();
    assert_eq!(w.buffer().text(), "draft");
}

#[cfg(unix)]
#[test]
fn invalid_external_text_leaves_the_starter_usable_for_a_later_open() {
    let (ui, mut scene) = launch();
    let path = std::env::temp_dir().join(format!("edit-incoming-{}.txt", std::process::id()));
    {
        use std::io::Write;
        let mut f = std::fs::File::create_new(&path).unwrap();
        f.write_all(&[0xff]).unwrap();
    }
    let bad = incoming(path.to_str().unwrap());
    std::fs::remove_file(path).unwrap();
    assert_eq!(ui.receive(bad), Err(sumi::document::Error::Invalid));
    scene.update(800, 600, 1).unwrap();
    assert!(ui.model.borrow().buffer().text().is_empty());
    assert_eq!(ui.model.borrow().tabs.keys().len(), 1);
    ui.receive(incoming("app.toml")).unwrap();
    scene.update(800, 600, 1).unwrap();
    assert_eq!(ui.model.borrow().tabs.keys().len(), 1);
    assert_eq!(
        ui.model.borrow().buffer().text(),
        include_str!("../app.toml")
    );
}

#[test]
fn secondary_click_preserves_selected_text_only_inside_the_range() {
    let (ui, mut scene) = launch();
    scene.commit_text("contents");
    scene.update(800, 600, 1).unwrap();
    scene.invoke(Command::SelectAll).unwrap();
    scene.update(800, 600, 1).unwrap();
    let mut pixels = vec![0; 800 * 600];
    let mut canvas =
        kami::Canvas::new(&mut pixels, 800, 600, 800, 1, sumi_gfx::Format::Opaque).unwrap();
    scene.paint(&mut canvas, true).unwrap();
    let r = scene.tree().bounds(scene.id(10001).unwrap()).unwrap();
    for (dx, expected) in [(42, "contents"), (230, "")] {
        for down in [true, false] {
            scene.pointer(r.x + dx, r.y + 4, true, down).unwrap();
        }
        scene.update(800, 600, 1).unwrap();
        assert_eq!(ui.model.borrow().buffer().selected(VIEW), expected);
        assert!(
            scene
                .menu_rows()
                .iter()
                .any(|r| r.label == "Copy" && r.enabled == !expected.is_empty())
        );
        scene.dismiss();
    }
    assert_eq!(ui.model.borrow().buffer().text(), "contents");
}

#[test]
fn editor_never_creates_a_revision_too_large_to_publish() {
    use kami::document::Model;
    use sumi_proto::dir::publish::LIMIT;
    let mut w = Workspace::start();
    w.input(&"a".repeat(LIMIT));
    w.input("b");
    assert_eq!(w.buffer().text().len(), LIMIT);
    assert!(w.find("a", Some("ab")).is_err());
    let mut b = <editor::Buffer as Model>::load(&vec![b'a'; LIMIT + 1]).unwrap();
    assert!(b.read_only());
    b.select_all(VIEW);
    assert!(!b.insert(VIEW, "x"));
    assert!(!b.dirty());
}
