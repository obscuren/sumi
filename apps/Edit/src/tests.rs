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
    w.request_close(
        kami::document::Close::Quit,
        Box::new(|allow| assert!(!allow)),
    );
    assert!(matches!(w.panel, Panel::Confirm(_)));
    w.input("ignored");
    w.answer(Decision::Cancel).unwrap();
    assert_eq!(w.buffer().text(), "green blue green");
    w.command(&Command::Close).unwrap();
    w.answer(Decision::Save).unwrap();
    assert!(matches!(w.panel, Panel::Save(_, Some(_))));
    assert!(w.save_copy("../escaped").is_err());
    w.dismiss().unwrap();
    assert!(w.buffer().dirty());
    w.command(&Command::Close).unwrap();
    w.answer(Decision::Discard).unwrap();
    w.request_close(
        kami::document::Close::Quit,
        Box::new(|allow| assert!(allow)),
    );
    assert_eq!(w.panel, Panel::Waiting);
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
        w.files = vec![
            PrivateEntry::File("demo.project".into()),
            PrivateEntry::File("demo.c".into()),
        ];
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
    let file = std::fs::File::open(path).unwrap();
    let name = path.rsplit('/').next().unwrap();
    sumi::document::selected::Selected::read(file, name).unwrap()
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
    assert_eq!(w.panel, Panel::Save(w.active(), None));
    assert_eq!(
        w.selected(incoming("Cargo.toml")),
        Err(sumi::document::Error::Busy)
    );
    w.command(&Command::Close).unwrap();
    w.answer(Decision::Save).unwrap();
    assert!(matches!(w.panel, Panel::Save(_, Some(_))));
    assert!(w.buffer().dirty());
}

#[cfg(unix)]
#[test]
fn an_opened_file_shows_its_name_and_is_highlighted_by_it() {
    use editor::syntax::Language;
    let mut w = Workspace::start();
    w.selected(incoming("src/workspace.rs")).unwrap();
    assert_eq!(w.title(w.active()), "workspace.rs");
    assert_eq!(w.language(), Language::Rust);
    assert!(caption(w.title(w.active()), false, VIEW.0).ends_with(" workspace.rs"));
    w.selected(incoming("app.toml")).unwrap();
    assert_eq!(w.title(w.active()), "app.toml");
    assert_eq!(w.language(), Language::Plain);
}

#[cfg(unix)]
#[test]
fn the_longest_names_are_cut_where_they_are_shown() {
    use kami::semantics::{Publisher, Surface};
    use sumi_proto::{
        app::{NAME_MAX, deliverable},
        window::{MAX_TITLE_BYTES, SetTitle},
    };
    let names = [
        "n".repeat(NAME_MAX),
        "犬".repeat(66) + "ab",
        "犬".repeat(85),
        "🐕".repeat(63) + "abc",
        // One visible character that is too long for a title by itself.
        "a".to_owned() + &"\u{301}".repeat(127),
    ];
    for name in names {
        assert!(deliverable(&name));
        let (ui, mut scene) = launch();
        let file = std::fs::File::open("app.toml").unwrap();
        ui.receive(sumi::document::selected::Selected::read(file, &name).unwrap())
            .unwrap();
        let mut second = ui.extra(2);
        for dirty in [false, true] {
            if dirty {
                ui.update(|w| {
                    w.input("changed ");
                    Ok(())
                });
            }
            for scene in [&mut scene, &mut second] {
                for scale in [1, 2] {
                    scene.update(800, 600, scale).unwrap();
                    let (w, h) = (800 * u32::from(scale), 600 * u32::from(scale));
                    let mut pixels = vec![0; (w * h) as usize];
                    let format = sumi_gfx::Format::Opaque;
                    let mut canvas =
                        kami::Canvas::new(&mut pixels, w, h, w as usize, scale, format).unwrap();
                    scene.paint(&mut canvas, true).unwrap();
                }
                let title = scene.window_title().unwrap();
                assert!(title.len() <= MAX_TITLE_BYTES && title.ends_with('…'));
                let shown = title.trim_end_matches('…').rsplit(' ').next().unwrap();
                assert!(name.starts_with(shown), "{title}");
                // The buffer that a window uses to send its title.
                let title = title.to_owned();
                SetTitle { title }.encode(&mut [0; 160]).unwrap();
                let surface = Surface {
                    session: 1,
                    generation: 1,
                    window: 1,
                };
                Publisher::new(surface).publish(scene.tree()).unwrap();
            }
        }
        // The document keeps the whole name.
        let w = ui.model.borrow();
        assert_eq!(w.title(w.active()), name);
        assert!(w.buffer().text().starts_with("changed "));
    }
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

#[test]
fn logout_discard_waits_for_commit_and_can_be_aborted() {
    use kami::document::Close;
    use sumi::lifecycle::Attempt;
    let attempt = Attempt {
        session: 1,
        number: 2,
    };
    let mut w = Workspace::start();
    w.input("first");
    w.command(&Command::New).unwrap();
    w.input("second");
    let vote = Rc::new(RefCell::new(None));
    let out = vote.clone();
    w.request_close(
        Close::Session(attempt),
        Box::new(move |v| *out.borrow_mut() = Some(v)),
    );
    assert_eq!(w.buffer().text(), "first");
    w.answer(Decision::Discard).unwrap();
    assert_eq!(*vote.borrow(), None);
    assert_eq!(w.buffer().text(), "second");
    w.answer(Decision::Discard).unwrap();
    assert_eq!(*vote.borrow(), Some(true));
    assert!(!w.input("ignored"));
    w.abort(attempt);
    assert!(w.answer(Decision::Discard).is_err());
    assert!(w.input("!"));
    assert_eq!(w.tabs.keys().len(), 2);
    assert!(
        w.tabs
            .keys()
            .iter()
            .all(|&id| w.docs.model(id).unwrap().dirty())
    );
}

#[test]
fn a_second_return_does_not_discard_the_second_file() {
    let (ui, mut scene) = launch();
    let vote = Rc::new(RefCell::new(None));
    let out = vote.clone();
    ui.update(|w| {
        w.input("first");
        w.command(&Command::New)?;
        w.input("second");
        w.request_close(
            kami::document::Close::Quit,
            Box::new(move |allow| *out.borrow_mut() = Some(allow)),
        );
        Ok(())
    });
    scene.update(800, 600, 1).unwrap();
    scene.key(0x2b, mods::SHIFT, false);
    scene.key(0x28, 0, false);
    assert_eq!(*vote.borrow(), None);
    // It comes before the next prompt is on screen, and "Cancel" has the focus there.
    scene.key(0x28, 0, false);
    assert_eq!(*vote.borrow(), Some(false));
    assert_eq!(ui.model.borrow().buffer().text(), "second");
    assert_eq!(ui.model.borrow().tabs.keys().len(), 2);
}

#[test]
fn escape_in_close_save_as_cancels_the_entire_quit() {
    let (ui, mut scene) = launch();
    let vote = Rc::new(RefCell::new(None));
    let out = vote.clone();
    ui.update(|w| {
        w.input("first");
        w.command(&Command::New)?;
        w.input("second");
        w.request_close(
            kami::document::Close::Quit,
            Box::new(move |allow| *out.borrow_mut() = Some(allow)),
        );
        w.answer(Decision::Discard)?;
        w.answer(Decision::Save)
    });
    scene.update(800, 600, 1).unwrap();
    scene.commit_text("../invalid");
    scene.key(0x28, 0, false);
    assert_eq!(*vote.borrow(), None);
    assert!(matches!(ui.model.borrow().panel, Panel::Save(_, Some(_))));
    scene.key(0x29, 0, false);
    assert_eq!(*vote.borrow(), Some(false));
    let mut w = ui.model.borrow_mut();
    assert_eq!(w.panel, Panel::None);
    assert!(
        w.tabs
            .keys()
            .iter()
            .all(|&id| w.docs.model(id).unwrap().dirty())
    );
    assert!(w.input("!"));
}

fn tab_menu(scene: &mut Scene, key: u64) {
    let id = scene.id(key).unwrap();
    let bounds = scene.tree().bounds(id).unwrap();
    let focus = scene.focused();
    scene
        .pointer(bounds.x + 1, bounds.y + 1, true, true)
        .unwrap();
    assert!(scene.menu_rows().is_empty());
    assert_eq!(scene.focused(), focus);
    scene
        .pointer(bounds.x + 1, bounds.y + 1, true, false)
        .unwrap();
    assert_eq!(scene.focused(), focus);
}

#[test]
fn inactive_tab_menu_validates_its_own_document_and_rejects_stale_close() {
    let (ui, mut scene) = launch();
    let first = ui.model.borrow().active();
    ui.update(|w| {
        *w.docs.model_mut(first)? = editor::Buffer::new("big".into()).with_limit(1);
        w.command(&Command::New)?;
        w.input("active");
        Ok(())
    });
    let second = ui.model.borrow().active();
    scene.update(800, 600, 1).unwrap();
    tab_menu(&mut scene, 101);
    assert_eq!(ui.model.borrow().active(), second);
    assert_eq!(ui.model.borrow().buffer().text(), "active");
    let rows = scene.menu_rows();
    assert_eq!(
        rows.iter()
            .map(|r| (r.label.as_str(), r.enabled))
            .collect::<Vec<_>>(),
        [("Save", false), ("Close", true), ("Close Others", true)]
    );
    ui.update(|w| {
        w.reorder(false);
        Ok(())
    });
    assert_eq!(
        scene.menu_key(kami::MenuKey::Enter),
        Err(kami::Reject::Stale)
    );
    scene.update(800, 600, 1).unwrap();
    tab_menu(&mut scene, 101);
    scene.menu_key(kami::MenuKey::Enter).unwrap();
    assert_eq!(ui.model.borrow().tabs.keys(), &[second]);
    assert!(ui.model.borrow().docs.model(first).is_none());
    scene.update(800, 600, 1).unwrap();
    scene.focus(scene.id(102).unwrap()).unwrap();
    scene.key(0x43, mods::SHIFT, false);
    assert!(
        !scene
            .menu_rows()
            .iter()
            .find(|r| r.label == "Close Others")
            .unwrap()
            .enabled
    );
}

#[test]
fn inactive_close_others_cancels_atomically_and_keeps_target_dirty() {
    let (ui, mut scene) = launch();
    let keep = ui.model.borrow().active();
    ui.update(|w| {
        w.input("keep");
        for text in ["first", "second"] {
            w.command(&Command::New)?;
            w.input(text);
        }
        Ok(())
    });
    let original = ui.model.borrow().active();
    for cancel in [true, false] {
        scene.update(800, 600, 1).unwrap();
        tab_menu(&mut scene, 101);
        assert_eq!(ui.model.borrow().active(), original);
        scene.menu_key(kami::MenuKey::End).unwrap();
        scene.menu_key(kami::MenuKey::Enter).unwrap();
        ui.update(|w| {
            assert_eq!(w.buffer().text(), "first");
            w.answer(Decision::Discard)?;
            assert_eq!(w.buffer().text(), "second");
            w.answer(if cancel {
                Decision::Cancel
            } else {
                Decision::Discard
            })
        });
        if cancel {
            assert_eq!(ui.model.borrow().tabs.keys().len(), 3);
        }
    }
    let w = ui.model.borrow();
    assert_eq!(w.tabs.keys(), &[keep]);
    assert_eq!(w.buffer().text(), "keep");
    assert!(w.buffer().dirty());
}

#[test]
fn inactive_save_as_stays_bound_to_the_tab_and_never_uses_a_replacement() {
    let (ui, mut scene) = launch();
    let target = ui.model.borrow().active();
    ui.update(|w| {
        w.input("target");
        w.command(&Command::New)?;
        w.input("original");
        Ok(())
    });
    let active = ui.model.borrow().active();
    scene.update(800, 600, 1).unwrap();
    tab_menu(&mut scene, 101);
    scene.menu_key(kami::MenuKey::Enter).unwrap();
    assert_eq!(ui.model.borrow().panel, Panel::Save(target, None));
    assert_eq!(ui.model.borrow().active(), active);
    ui.update(Workspace::dismiss);
    scene.update(800, 600, 1).unwrap();
    tab_menu(&mut scene, 101);
    ui.update(|w| {
        w.tab_command(target, &Command::Close)?;
        w.answer(Decision::Discard)?;
        w.command(&Command::New)
    });
    assert_eq!(
        scene.menu_key(kami::MenuKey::Enter),
        Err(kami::Reject::Stale)
    );
    let w = ui.model.borrow();
    assert_eq!(w.panel, Panel::None);
    assert_eq!(w.docs.model(active).unwrap().text(), "original");
    assert!(w.buffer().text().is_empty());
}

#[test]
fn save_panel_keeps_keyboard_filename_focus_and_rejects_escaping_folder() {
    let (ui, mut scene) = launch();
    scene.commit_text("hello");
    scene.update(800, 600, 1).unwrap();
    scene.key(22, mods::CTRL, false);
    scene.update(800, 600, 1).unwrap();
    scene.commit_text("hello.rs");
    assert_eq!(ui.name.get(), "hello.rs");
    assert_eq!(ui.model.borrow().buffer().text(), "hello");
    assert!(ui.model.borrow_mut().create_folder("../outside").is_err());
    assert_eq!(ui.model.borrow().folder.path(), "");
    assert!(ui.model.borrow().buffer().dirty());
}

#[test]
#[cfg(unix)]
fn create_folder_save_navigate_and_reopen_from_private_storage() {
    let dir = std::env::temp_dir().join(format!("edit-folders-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let (ui, mut scene) = launch();
    ui.update(|w| {
        *w = Workspace::preview(dir.clone());
        Ok(())
    });
    scene.update(800, 600, 1).unwrap();
    let click = |scene: &mut Scene, key| {
        let bounds = scene.tree().bounds(scene.id(key).unwrap()).unwrap();
        for down in [true, false] {
            scene
                .pointer(bounds.x + 2, bounds.y + 2, false, down)
                .unwrap();
        }
        scene.update(800, 600, 1).unwrap();
    };
    scene.commit_text("fn main() {}");
    scene.update(800, 600, 1).unwrap();
    scene.key(22, mods::CTRL, false);
    scene.update(800, 600, 1).unwrap();
    scene.commit_text("hello.rs");
    scene.update(800, 600, 1).unwrap();
    click(&mut scene, 62);
    scene.commit_text("samples");
    scene.update(800, 600, 1).unwrap();
    click(&mut scene, 63);
    assert_eq!(ui.model.borrow().folder.path(), "samples");
    assert_eq!(ui.name.get(), "hello.rs");
    click(&mut scene, 64);
    scene.key(0x28, 0, false);
    finish_io(&ui);
    scene.update(800, 600, 1).unwrap();
    assert_eq!(scene.focused(), scene.id(10001));
    assert_eq!(
        std::fs::read_to_string(dir.join("samples/hello.rs")).unwrap(),
        "fn main() {}"
    );
    scene.invoke(Command::Close).unwrap();
    scene.update(800, 600, 1).unwrap();
    scene.invoke(Command::Open).unwrap();
    scene.update(800, 600, 1).unwrap();
    click(&mut scene, 61);
    assert_eq!(ui.model.borrow().folder.path(), "");
    click(&mut scene, 70);
    assert_eq!(ui.model.borrow().folder.path(), "samples");
    assert!(scene.invoke(Command::Custom("edit.build".into())).is_err());
    click(&mut scene, 70);
    finish_io(&ui);
    assert_eq!(ui.model.borrow().buffer().text(), "fn main() {}");
    assert_eq!(ui.model.borrow().panel, Panel::None);
    std::fs::remove_file(dir.join("samples/hello.rs")).unwrap();
    std::fs::remove_dir(dir.join("samples")).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
#[cfg(unix)]
fn keyboard_save_preserves_default_root_for_plain_and_external_launch() {
    let dir = std::env::temp_dir().join(format!("edit-keyboard-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    for (name, expected) in [
        ("hello.rs", "fn main() {}"),
        ("copy.toml", include_str!("../app.toml")),
    ] {
        let (ui, mut scene) = launch();
        ui.update(|w| {
            *w = Workspace::preview(dir.clone());
            Ok(())
        });
        if name == "copy.toml" {
            ui.receive(incoming("app.toml")).unwrap();
        } else {
            scene.commit_text(expected);
        }
        scene.update(800, 600, 1).unwrap();
        scene.key(22, mods::CTRL, false);
        scene.update(800, 600, 1).unwrap();
        scene.commit_text(name);
        scene.key(0x28, 0, false);
        finish_io(&ui);
        scene.update(800, 600, 1).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join(name)).unwrap(), expected);
        assert_eq!(ui.model.borrow().panel, Panel::None);
        assert!(!ui.model.borrow().buffer().dirty());
        scene.commit_text("!");
        assert!(ui.model.borrow().buffer().dirty());
    }
    for name in ["hello.rs", "copy.toml"] {
        std::fs::remove_file(dir.join(name)).unwrap();
    }
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn secondary_root_shares_bytes_but_not_the_selection() {
    let (ui, mut first) = launch();
    let button = first.tree().bounds(first.id(700).unwrap()).unwrap();
    println!(
        "New View bounds {} {} {} {}",
        button.x, button.y, button.w, button.h
    );
    assert!(button.x >= 0 && button.x + button.w as i32 <= 800);
    first.commit_text("abc");
    first.key(0x50, 0, false);
    let mut second = ui.extra(2);
    second.update(600, 400, 1).unwrap();
    second.commit_text("x");
    let w = ui.model.borrow();
    assert_eq!(w.buffer().text(), "xabc");
    assert_eq!(w.buffer().view(editor::ViewId(2)).caret, 1);
    assert_eq!(w.buffer().view(VIEW).caret, 3);
    assert!(w.buffer().dirty());
}

#[test]
fn export_never_clears_dirty_and_a_late_reply_cannot_dismiss_another_panel() {
    let (ui, mut scene) = launch();
    scene.commit_text("snapshot");
    assert!(ui.export().is_none());
    let id = ui.model.borrow().active();
    ui.model.borrow_mut().panel = Panel::Save(id, None);
    ui.name.set("../no".into());
    assert!(ui.export().is_none());
    ui.name.set("document.txt".into());
    let q = ui.export().unwrap();
    assert_eq!(q.bytes, b"snapshot");
    (q.completed)(false);
    assert!(ui.model.borrow().buffer().dirty());
    let q = ui.export().unwrap();
    ui.name.set("next.txt".into());
    (q.completed)(true);
    assert_eq!(ui.model.borrow().panel, Panel::Save(id, None));
    assert_eq!(ui.name.get(), "next.txt");
    assert!(ui.model.borrow().status.contains("document.txt"));
    let q = ui.export().unwrap();
    ui.model.borrow_mut().panel = Panel::Find;
    (q.completed)(true);
    assert_eq!(ui.model.borrow().panel, Panel::Find);
    assert!(ui.model.borrow().buffer().dirty());
}

#[test]
fn recycled_view_resets_every_tab_without_touching_live_views_or_edits() {
    use editor::ViewId;
    let (ui, _main) = launch();
    let mut old = ui.extra(2);
    let mut live = ui.extra(3);
    old.update(600, 400, 1).unwrap();
    live.update(600, 400, 1).unwrap();
    let mut w = ui.model.borrow_mut();
    w.input("first\nline");
    w.command(&Command::New).unwrap();
    w.input("second\nline");
    let mut snapshots = Vec::new();
    for doc in w.tabs.keys().to_vec() {
        let b = w.docs.model_mut(doc).unwrap();
        b.select(ViewId(2), 1, 4);
        b.scroll(ViewId(2), 1, 7);
        b.select(ViewId(3), 2, 5);
        b.scroll(ViewId(3), 1, 3);
        snapshots.push((
            doc,
            b.text().to_owned(),
            b.revision(),
            b.view(VIEW),
            b.view(ViewId(3)),
        ));
    }
    drop(w);
    old.close();
    let mut replacement = ui.extra(2);
    replacement.update(600, 400, 1).unwrap();
    let w = ui.model.borrow();
    for (doc, text, revision, main, other) in snapshots {
        let b = w.docs.model(doc).unwrap();
        assert_eq!(b.view(ViewId(2)), editor::View::default());
        assert_eq!(b.view(VIEW), main);
        assert_eq!(b.view(ViewId(3)), other);
        assert_eq!(b.text(), text);
        assert_eq!(b.revision(), revision);
        assert!(b.dirty() && b.can_undo());
    }
    drop(w);
    replacement.commit_text("new ");
    replacement.update(600, 400, 1).unwrap();
    assert_eq!(ui.model.borrow().buffer().text(), "new second\nline");
    assert_eq!(ui.model.borrow().buffer().view(ViewId(2)).caret, 4);
}

#[test]
fn recycled_view_waits_for_frozen_documents_before_resetting() {
    let (ui, _main) = launch();
    let mut old = ui.extra(2);
    old.update(600, 400, 1).unwrap();
    old.commit_text("draft");
    old.close();
    ui.update(|w| w.command(&Command::Close));
    let mut replacement = ui.extra(2);
    replacement.update(600, 400, 1).unwrap();
    assert!(replacement.id(900).is_none());
    ui.update(|w| w.answer(Decision::Cancel));
    replacement.update(600, 400, 1).unwrap();
    replacement.commit_text("new ");
    assert_eq!(ui.model.borrow().buffer().text(), "new draft");
}

#[test]
#[cfg(unix)]
fn private_tree_preserves_range_targets_clicked_row_and_rejects_stale_choices() {
    let dir = std::env::temp_dir().join(format!("edit-range-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    for file in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(dir.join(file), file).unwrap();
    }
    let (ui, mut scene) = launch();
    ui.update(|w| {
        *w = Workspace::preview(dir.clone());
        w.input("draft");
        w.command(&Command::Open)
    });
    scene.update(800, 600, 1).unwrap();
    let tree = scene.id(69).expect("folder tree");
    assert_eq!(scene.focused(), Some(tree));
    scene.key(0x51, mods::SHIFT, false);
    scene.update(800, 600, 1).unwrap();
    let right = |scene: &mut Scene, row| {
        let r = scene.tree().bounds(tree).unwrap();
        let y = (r.y..r.y + r.h as i32)
            .find(|&y| scene.tree().row_at(tree, r.x + 1, y) == Some(row))
            .unwrap();
        for down in [true, false] {
            scene.pointer(r.x + 1, y, true, down).unwrap();
        }
    };
    right(&mut scene, 3);
    assert_eq!(ui.selected.get(), [3]);
    scene.key(0x29, 0, false);
    assert_eq!(scene.focused(), Some(tree));
    scene.key(0x52, 0, false);
    scene.key(0x52, 0, false);
    scene.key(0x51, mods::SHIFT, false);
    scene.update(800, 600, 1).unwrap();
    right(&mut scene, 1);
    assert_eq!(ui.selected.get(), [2, 1]);
    assert_eq!(ui.model.borrow().buffer().text(), "draft");
    scene.menu_key(kami::MenuKey::End).unwrap();
    scene.menu_key(kami::MenuKey::Enter).unwrap();
    scene.update(800, 600, 1).unwrap();
    assert_eq!(scene.focused(), Some(tree));
    scene.key(0x43, mods::SHIFT, false);
    scene.key(0x28, 0, false);
    finish_io(&ui);
    scene.update(800, 600, 1).unwrap();
    assert_eq!(ui.model.borrow().buffer().text(), "b.txt");
    assert_eq!(scene.window_title(), Some("Sumi Edit — b.txt"));
    scene.invoke(Command::New).unwrap();
    scene.update(800, 600, 1).unwrap();
    scene.invoke(Command::Paste).unwrap();
    scene.update(800, 600, 1).unwrap();
    assert_eq!(ui.model.borrow().buffer().text(), "a.txt");
    scene.invoke(Command::Open).unwrap();
    scene.update(800, 600, 1).unwrap();
    scene.invoke(Command::SelectAll).unwrap();
    scene.update(800, 600, 1).unwrap();
    assert_eq!(ui.selected.get().len(), 3);
    scene.invoke(Command::Copy).unwrap();
    scene.update(800, 600, 1).unwrap();
    scene.key(0x65, 0, false);
    ui.selected.set(vec![]);
    assert_eq!(
        scene.menu_key(kami::MenuKey::Enter),
        Err(kami::Reject::Stale)
    );
    scene.update(800, 600, 1).unwrap();
    scene.key(0x51, 0, false);
    scene.update(800, 600, 1).unwrap();
    scene.key(0x65, 0, false);
    std::fs::remove_file(dir.join("a.txt")).unwrap();
    scene.menu_key(kami::MenuKey::Enter).unwrap();
    scene.update(800, 600, 1).unwrap();
    assert_eq!(ui.model.borrow().panel, Panel::Open);
    assert!(ui.selected.get().is_empty());
    assert_eq!(scene.invoke(Command::Open), Err(kami::Reject::Disabled));
    scene.key(0x29, 0, false);
    scene.update(800, 600, 1).unwrap();
    scene.invoke(Command::New).unwrap();
    scene.update(800, 600, 1).unwrap();
    scene.invoke(Command::Paste).unwrap();
    assert_eq!(ui.model.borrow().buffer().text(), "a.txt\nb.txt\nc.txt");
    std::fs::remove_file(dir.join("b.txt")).unwrap();
    std::fs::remove_file(dir.join("c.txt")).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn full_tab_strip_disables_file_open_without_falling_back_to_the_document() {
    let (ui, mut scene) = launch();
    ui.update(|w| {
        while w.enabled(&Command::New) {
            w.command(&Command::New)?;
        }
        w.input("unsaved");
        w.panel = Panel::Open;
        w.files = vec![PrivateEntry::File("notes".into())];
        Ok(())
    });
    scene.update(800, 600, 1).unwrap();
    scene.key(0x65, 0, false);
    let menu = scene.menu_rows();
    assert!(menu.iter().any(|r| r.label == "Open" && !r.enabled));
    assert!(menu.iter().any(|r| r.label == "Copy Path" && r.enabled));
    scene.dismiss();
    for command in [Command::Open, Command::Cut, Command::Paste, Command::Undo] {
        assert_eq!(scene.invoke(command), Err(kami::Reject::Disabled));
    }
    assert_eq!(ui.model.borrow().buffer().text(), "unsaved");
    assert_eq!(ui.model.borrow().panel, Panel::Open);
}

#[test]
#[cfg(unix)]
fn failed_refresh_retires_old_rows() {
    let dir = std::env::temp_dir().join(format!("edit-refresh-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut w = Workspace::preview(dir.clone());
    std::fs::write(dir.join("a"), "").unwrap();
    w.command(&Command::Open).unwrap();
    let id = w.open_rows().next().unwrap().0;
    w.dismiss().unwrap();
    std::fs::remove_file(dir.join("a")).unwrap();
    std::fs::remove_dir(&dir).unwrap();
    w.command(&Command::Open).unwrap();
    assert!(w.open_rows().next().is_none());
    w.dismiss().unwrap();
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("b"), "").unwrap();
    w.command(&Command::Open).unwrap();
    let fresh = w.open_rows().next().unwrap().0;
    std::fs::remove_file(dir.join("b")).unwrap();
    std::fs::remove_dir(dir).unwrap();
    assert_ne!(id, fresh);
}

#[test]
fn captions_follow_the_shared_tab_and_edits_but_distinguish_views() {
    let (ui, mut first) = launch();
    let mut second = ui.extra(2);
    second.update(600, 400, 1).unwrap();
    assert_eq!(first.window_title(), Some("Sumi Edit — Untitled"));
    assert_eq!(second.window_title(), Some("Sumi Edit — View 2 · Untitled"));
    second.commit_text("private contents");
    first.update(800, 600, 1).unwrap();
    second.update(600, 400, 1).unwrap();
    assert_eq!(first.window_title(), Some("Sumi Edit — * Untitled"));
    assert_eq!(
        second.window_title(),
        Some("Sumi Edit — View 2 · * Untitled")
    );
    first.invoke(Command::New).unwrap();
    second.update(600, 400, 1).unwrap();
    assert_eq!(second.window_title(), Some("Sumi Edit — View 2 · Untitled"));
}

#[test]
fn captions_hide_parent_directories_and_bound_unicode_names() {
    assert_eq!(
        caption("private/folder/notes.txt", true, 1),
        "Sumi Edit — * notes.txt"
    );
    let title = caption(&format!("private/{}", "🦊".repeat(80)), true, 3);
    assert!(
        title.len() <= 128 && title.starts_with("Sumi Edit — View 3 · * ") && title.ends_with('…')
    );
}

#[test]
#[cfg(unix)]
fn slow_export_allows_input_and_cannot_dismiss_a_reopened_save_panel() {
    use kami::document::Close;
    use std::{io::Write, sync::mpsc, time::Instant};
    use sumi::lifecycle::Attempt;

    let dir = std::env::temp_dir().join(format!("edit-export-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let (ui, mut scene) = launch();
    ui.update(|w| {
        *w = Workspace::preview(dir.clone());
        Ok(())
    });
    scene.update(800, 600, 1).unwrap();
    scene.commit_text("snapshot");
    let id = ui.model.borrow().active();
    let save_panel = |scene: &mut Scene| {
        scene.update(800, 600, 1).unwrap();
        scene.key(22, mods::CTRL, false);
        scene.update(800, 600, 1).unwrap();
        scene.commit_text("document.txt");
        scene.update(800, 600, 1).unwrap();
    };
    save_panel(&mut scene);
    let kami::Export {
        name,
        bytes,
        completed,
    } = ui.export().unwrap();
    // Stand in for the desktop publisher. Hold the write across the UI
    // actions deterministically, without relying on a scheduler race.
    let path = dir.join(name);
    let (started, ready) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let writer = std::thread::spawn(move || {
        let mut file = std::fs::File::create_new(&path).unwrap();
        started.send(()).unwrap();
        gate.recv().unwrap();
        file.write_all(&bytes).unwrap();
        file.sync_all().unwrap();
        path
    });
    ready.recv().unwrap();
    ui.update(Workspace::dismiss);
    scene.update(800, 600, 1).unwrap();
    scene.invoke(Command::New).unwrap();
    scene.update(800, 600, 1).unwrap();
    let start = Instant::now();
    scene.commit_text("still typing");
    scene.update(800, 600, 1).unwrap();
    eprintln!(
        "Edit host input through layout during blocked export {:?}",
        start.elapsed()
    );
    assert_eq!(ui.model.borrow().buffer().text(), "still typing");
    let attempt = Attempt {
        session: 1,
        number: 2,
    };
    {
        let mut w = ui.model.borrow_mut();
        w.request_close(
            Close::Session(attempt),
            Box::new(|_| panic!("cancelled vote")),
        );
        assert!(matches!(w.panel, Panel::Confirm(_)));
        w.abort(attempt);
        w.switch(id).unwrap();
    }
    ui.changed();
    scene.update(800, 600, 1).unwrap();
    save_panel(&mut scene);
    release.send(()).unwrap();
    let path = writer.join().unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"snapshot");
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();
    completed(true);
    let w = ui.model.borrow();
    assert_eq!(w.panel, Panel::Save(id, None));
    assert_eq!(ui.name.get(), "document.txt");
    assert!(
        w.tabs
            .keys()
            .iter()
            .all(|&id| w.docs.model(id).unwrap().dirty())
    );
}

// Host scenes have no kernel port. Drive the same UI / worker boundary
// explicitly, always releasing the model borrow before the worker runs.
fn finish_io(ui: &Ui) {
    let (token, work) = ui.model.borrow_mut().take_io().unwrap();
    let result = std::thread::spawn(work).join().unwrap();
    ui.update(|w| w.complete_io(token, Some(result)));
}

#[test]
#[cfg(unix)]
fn publication_preserves_later_input_and_does_not_target_a_replacement_tab() {
    let dir = std::env::temp_dir().join(format!("edit-worker-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut w = Workspace::preview(dir.clone());
    let original = w.active();
    w.input("snapshot");
    w.command(&Command::Save).unwrap();
    w.save_copy("copy.txt").unwrap();
    let (token, work) = w.take_io().unwrap();
    let (release, wait) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        wait.recv().unwrap();
        work()
    });
    assert!(w.input(" + new edits"));
    assert!(!w.enabled(&Command::Save));
    assert!(!w.enabled(&Command::Close));
    assert_eq!(w.command(&Command::Close), Err(sumi::document::Error::Busy));
    w.command(&Command::New).unwrap();
    let current = w.active();
    w.input("other");
    release.send(()).unwrap();
    w.complete_io(token, Some(writer.join().unwrap())).unwrap();
    assert_eq!(std::fs::read(dir.join("copy.txt")).unwrap(), b"snapshot");
    assert_eq!(w.active(), current);
    assert_eq!(w.buffer().text(), "other");
    assert!(w.buffer().dirty());
    w.switch(original).unwrap();
    assert_eq!(w.buffer().text(), "snapshot + new edits");
    assert!(w.buffer().dirty());
    w.command(&Command::Undo).unwrap();
    assert!(!w.buffer().dirty());

    w.command(&Command::Open).unwrap();
    let entry = w.files[0].clone();
    w.choose_entry(&entry).unwrap();
    let (late, load) = w.take_io().unwrap();
    let result = load();
    w.command(&Command::Close).unwrap();
    assert_eq!(w.active(), current);
    w.complete_io(late, Some(result)).unwrap();
    assert_eq!(w.tabs.keys(), &[current]);
    assert_eq!(w.buffer().text(), "other");
    std::fs::remove_file(dir.join("copy.txt")).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
#[cfg(unix)]
fn cancelling_or_failing_a_dirty_close_preserves_the_draft_and_replies_once() {
    use kami::document::Close;
    let dir = std::env::temp_dir().join(format!("edit-cancel-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut w = Workspace::preview(dir.clone());
    w.input("draft");
    let votes = Rc::new(RefCell::new(Vec::new()));
    for attempt in 0..4 {
        let v = votes.clone();
        w.request_close(
            Close::Quit,
            Box::new(move |allow| v.borrow_mut().push(allow)),
        );
        w.answer(Decision::Save).unwrap();
        w.save_copy("draft.txt").unwrap();
        let (token, work) = w.take_io().unwrap();
        match attempt {
            0 => {
                w.cancel_io().unwrap();
                let result = work();
                assert!(matches!(result, Err(sumi::document::Error::Cancelled)));
                w.complete_io(token, Some(result)).unwrap();
                assert!(!dir.join("draft.txt").exists());
            }
            1 => {
                drop(work);
                assert!(w.complete_io(token, None).is_err());
            }
            2 => {
                std::fs::write(dir.join("draft.txt"), "competing").unwrap();
                assert!(w.complete_io(token, Some(work())).is_err());
                assert_eq!(std::fs::read(dir.join("draft.txt")).unwrap(), b"competing");
                std::fs::remove_file(dir.join("draft.txt")).unwrap();
            }
            _ => {
                let result = work();
                w.cancel_io().unwrap();
                w.complete_io(token, Some(result)).unwrap();
                assert_eq!(std::fs::read(dir.join("draft.txt")).unwrap(), b"draft");
            }
        }
        assert_eq!(votes.borrow().len(), attempt + 1);
        assert_eq!(w.buffer().dirty(), attempt < 3);
    }
    assert_eq!(*votes.borrow(), [false, false, false, true]);
    std::fs::remove_file(dir.join("draft.txt")).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
#[cfg(unix)]
fn quit_during_save_waits_and_rechecks_the_current_revision() {
    use kami::document::Close;
    let dir = std::env::temp_dir().join(format!("edit-deferred-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    for case in ["clean", "edited", "failed", "cancelled", "aborted"] {
        let mut w = Workspace::preview(dir.clone());
        w.input("snapshot");
        w.command(&Command::Save).unwrap();
        w.save_copy(case).unwrap();
        let (token, work) = w.take_io().unwrap();
        let votes = Rc::new(RefCell::new(Vec::new()));
        let v = votes.clone();
        let attempt = sumi::lifecycle::Attempt {
            session: 8,
            number: 7,
        };
        let request = if case == "aborted" {
            Close::Session(attempt)
        } else {
            Close::Quit
        };
        w.request_close(request, Box::new(move |allow| v.borrow_mut().push(allow)));
        assert!(votes.borrow().is_empty());
        match case {
            "edited" => {
                assert!(w.input(" later"));
            }
            "failed" => {
                std::fs::write(dir.join(case), "competing").unwrap();
            }
            "cancelled" => w.cancel_io().unwrap(),
            "aborted" => w.abort(attempt),
            _ => (),
        }
        let result = w.complete_io(token, Some(work()));
        assert_eq!(result.is_err(), case == "failed");
        if case == "edited" {
            assert!(votes.borrow().is_empty());
            assert!(matches!(w.panel, Panel::Confirm(_)));
            w.answer(Decision::Cancel).unwrap();
            assert_eq!(w.buffer().text(), "snapshot later");
        }
        if case == "aborted" {
            assert!(votes.borrow().is_empty());
            assert_eq!(w.panel, Panel::None);
        } else {
            assert_eq!(*votes.borrow(), [case == "clean"]);
        }
        if case != "cancelled" {
            std::fs::remove_file(dir.join(case)).unwrap();
        }
    }
    std::fs::remove_dir(dir).unwrap();
}
/// `cargo xtask editor-check` goes there with the same keys, and waits for the same pixel.
#[test]
fn new_view_is_three_steps_back_from_the_text() {
    let (_ui, mut scene) = launch();
    let ring = |scene: &mut Scene| {
        let mut pixels = vec![0; 800 * 600];
        let mut canvas =
            kami::Canvas::new(&mut pixels, 800, 600, 800, 1, sumi_gfx::Format::Opaque).unwrap();
        scene.paint(&mut canvas, true).unwrap();
        // (540, 146) on the screen, in a window at (132, 140).
        pixels[6 * 800 + 408] == 0xff5e5e5a
    };
    for _ in 0..3 {
        assert!(!ring(&mut scene));
        scene.key(kami::keys::TAB, mods::SHIFT, false);
        scene.update(800, 600, 1).unwrap();
    }
    assert_eq!(scene.focused(), scene.id(700));
    assert!(ring(&mut scene));
}
