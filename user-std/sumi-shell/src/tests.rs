use super::*;
#[test]
fn command_entry_is_explicit_and_never_uses_an_application_label() {
    use sumi_exchange::program::{Message, Program};
    let mut l = Launcher::default();
    l.refresh(vec![Program {
        id: 43,
        title: "echo surprise".into(),
        bundle: "org.text".into(),
        directory: "Text.app".into(),
        home: false,
        problem: String::new(),
        available: true,
    }]);
    l.insert("echo");
    l.toggle_mode();
    assert_eq!(l.selection(1), Some(Message::Open(1, 43)));
    assert_eq!(l.terminal_selection(1), None);
    l.terminal = true;
    assert_eq!(
        l.terminal_selection(1),
        Some(Message::Terminal(
            1,
            Some("open /applications/Text.app".into())
        ))
    );
    l.toggle_mode();
    assert!(l.selection(2).is_none());
    l.insert("echo hi");
    l.insert("\n");
    assert_eq!(
        l.selection(3),
        Some(Message::Terminal(3, Some("echo hi".into())))
    );
    l.reset();
    assert_eq!(l.selection(4), Some(Message::Open(4, 43)));
    let mut b = model(1);
    assert!(Menu::open(&b, Target::Start).is_none());
    b.terminal = true;
    let second = |b: &Bar| {
        let mut menu = Menu::open(b, Target::Start).unwrap();
        menu.step(1);
        menu.choose(b)
    };
    assert_ne!(second(&b), Some(Action::Shortcut));
    b.shortcut = Some("Doom".into());
    assert_eq!(second(&b), Some(Action::Shortcut));
    assert_eq!(
        Menu::open(&b, Target::Start).unwrap().choose(&b),
        Some(Action::Terminal)
    );
}
#[test]
fn a_draft_names_the_bundle_by_its_path() {
    use sumi_exchange::program::{Message, Program};
    let draft = |home, directory: &str| {
        let mut l = Launcher::default();
        l.terminal = true;
        l.refresh(vec![Program {
            id: 1,
            title: "echo surprise".into(),
            bundle: "org.text".into(),
            directory: directory.into(),
            home,
            problem: String::new(),
            available: true,
        }]);
        match l.terminal_selection(1) {
            Some(Message::Terminal(1, Some(line))) => Some(line),
            other => {
                assert_eq!(other, None);
                None
            }
        }
    };
    for (home, directory, line) in [
        (false, "Edit.app", "open /applications/Edit.app"),
        (true, "Edit.app", "open ~/applications/Edit.app"),
        // The shell only expands the tilde outside the quotes.
        (true, "My App.app", "open ~/applications/'My App.app'"),
        (false, "My App.app", "open /applications/'My App.app'"),
        (false, "-r.app", "open /applications/-r.app"),
    ] {
        assert_eq!(draft(home, directory).as_deref(), Some(line));
    }
    // Nothing that a shell could read as more than one plain name.
    for directory in [
        ".app",
        "it's.app",
        "$HOME.app",
        "a;b.app",
        "a\nb.app",
        "a*.app",
        "~.app",
        "\u{e9}.app",
        "Text",
    ] {
        assert_eq!(draft(true, directory), None, "{directory}");
    }
}
use sumi_proto::window::desktop::*;
#[test]
fn hostile_titles_are_one_bounded_label_and_long_names_do_not_cover_the_clock() {
    let mut b = model(3);
    let mut items = b.items.clone();
    items[0].title = Some("line\n\u{202e}two\t".into());
    items[2].title = Some("long é".repeat(18));
    b.windows(Windows {
        generation: 1,
        reason: UPDATE,
        revision: 2,
        items,
    })
    .unwrap();
    assert_eq!(b.items[0].title.as_deref(), Some("linetwo"));
    let mut pixels = vec![0; 640 * 30];
    b.paint(
        &b.layout(640),
        &mut pixels,
        &mut Default::default(),
        &Default::default(),
        "user · 11:00",
    )
    .unwrap();
}

#[test]
fn full_title_is_readable_without_changing_the_action_or_popup_bounds() {
    let mut bar = model(3);
    let name = "Wé e\u{301} ".repeat(14);
    bar.items.iter_mut().find(|i| i.id == 3).unwrap().title = Some(name.clone());
    let mut m = Menu::open(&bar, Target::Window(3)).unwrap();
    let action = m.choose(&bar);
    let height = m.height();
    m.paginate(14).unwrap();
    assert!(m.headings.len() > 1);
    assert_eq!(m.headings.concat(), name);
    assert!(m.headings.iter().all(|s| !s.starts_with('\u{301}')));
    assert!(Menu::HEADING.x + Menu::HEADING.w as i32 <= Menu::ARROWS[0].x);
    m.click(&bar, 249, 10, true);
    m.click(&bar, 225, 10, false);
    assert_eq!(m.page, 0);
    m.click(&bar, 249, 10, true);
    m.click(&bar, 249, 10, false);
    assert_eq!(m.page, 1);
    m.turn(-1);
    assert_eq!(m.page, 0);
    m.turn(-1);
    assert_eq!(m.page, m.headings.len() - 1);
    assert_eq!(m.choose(&bar), action);
    assert_eq!(m.height(), height);
    let mut pixels = vec![0; (height * Menu::WIDTH) as usize];
    m.paint(&mut pixels, &mut Default::default(), &Default::default())
        .unwrap();
}

#[test]
fn minimize_is_reversed_by_activation_and_not_a_resize_of_a_parked_window() {
    let mut bar = model(3);
    bar.items.iter_mut().find(|i| i.id == 3).unwrap().state = MINIMIZED;
    let m = Menu::open(&bar, Target::Window(3)).unwrap();
    assert_eq!(m.choose(&bar), Some(bar.manage(3, ACTIVATE, 0)));
    assert!(
        m.rows
            .iter()
            .all(|(_, q)| !matches!(q, Action::Manage(op) if op.operation==SET_STATE))
    );
}

#[test]
fn menus_only_act_on_live_windows_and_matching_clicks() {
    let mut bar = model(3);
    let mut m = Menu::open(&bar, Target::Window(3)).unwrap();
    assert_eq!(m.choose(&bar), Some(bar.manage(3, SET_STATE, MINIMIZED)));
    assert!(m.click(&bar, 40, 33, true).is_none());
    assert!(m.click(&bar, 40, 55, false).is_none());
    m.step(-1);
    assert_eq!(m.choose(&bar), Some(bar.manage(3, CLOSE, 0)));
    bar.items.retain(|i| i.id != 3);
    assert_eq!(m.choose(&bar), None);
    assert!(Menu::open(&bar, Target::Window(3)).is_none());
}
/// One row for each event, however far it turned.
#[test]
fn the_wheel_goes_the_way_it_is_rolled() {
    let mut m = Menu::open(&model(3), Target::Window(3)).unwrap();
    assert_eq!(m.selected, 0);
    m.wheel(1);
    assert_eq!(m.selected, 1);
    m.wheel(3);
    assert_eq!(m.selected, 2);
    m.wheel(-1);
    assert_eq!(m.selected, 1);
}
#[test]
fn start_menu_fits_all_pins_and_rejects_stale_choices() {
    for n in [0, 8] {
        let mut bar = model(n);
        bar.terminal = true;
        bar.launcher_relay = true;
        bar.pins = (1, vec!["Editor".to_string(); 24]);
        let mut m = Menu::open(&bar, Target::Start).unwrap();
        assert_eq!(m.choose(&bar), Some(Action::Terminal));
        assert!(m.height() * Menu::WIDTH <= 65536);
        m.step(1);
        assert_eq!(m.choose(&bar), Some(Action::Favourite(1, 0, false)));
        bar.pins.0 = 2;
        assert_eq!(m.choose(&bar), None);
        m.step(-1);
        m.step(-1);
        assert!(m.selected >= m.offset && m.selected < m.visible_end());
        assert_eq!(m.choose(&bar), Some(Action::Power));
        let mut pixels = vec![0; (m.height() * Menu::WIDTH) as usize];
        m.paint(&mut pixels, &mut Default::default(), &Default::default())
            .unwrap();
        assert!(pixels.iter().any(|&p| p != pixels[0]));
    }
}
#[test]
fn cycling_freezes_recency_and_never_activates_a_vanished_id() {
    let mut b = model(4);
    let mut s = Switcher::default();
    for id in [2, 1, 4, 3] {
        b.workspace.active = id;
        s.observe(&b);
    }
    assert_eq!(s.begin(&b), Some(4));
    assert_eq!(s.advance(), Some(1));
    b.workspace.active = 4;
    s.observe(&b);
    assert_eq!(s.selected(), Some(1));
    b.items.retain(|i| i.id != 1);
    s.observe(&b);
    assert_eq!(s.selected(), Some(2));
    assert_eq!(s.accept(&b), Some(b.manage(2, ACTIVATE, 0)));
    assert_eq!(s.accept(&b), None);
    assert_eq!(s.begin(&b), Some(3));
    s.cancel();
    assert_eq!(s.accept(&b), None);
}
#[test]
fn empty_and_singleton_switchers_do_not_invent_another_target() {
    let mut b = model(0);
    b.workspace.active = 0;
    let mut s = Switcher::default();
    assert_eq!(s.begin(&b), None);
    let mut b = model(1);
    b.workspace.active = 1;
    assert_eq!(s.begin(&b), Some(1));
    assert_eq!(s.advance(), Some(1));
    let mut pixels = vec![0; (Switcher::WIDTH * Switcher::HEIGHT) as usize];
    s.paint(
        &b,
        &mut pixels,
        &mut Default::default(),
        &Default::default(),
    )
    .unwrap();
    b.items.clear();
    assert_eq!(s.accept(&b), None);
}

#[test]
fn duplicate_window_titles_have_distinct_visible_prefixes() {
    let mut b = model(3);
    b.items[0].title = Some("Same".into());
    b.items[2].title = Some("Same".into());
    assert_eq!(b.label(&b.items[0]), "1 · Same");
    assert_eq!(b.label(&b.items[2]), "2 · Same");
}
#[test]
fn launch_preserves_selection_on_refresh_and_invalidates_changed_identity() {
    let p = |id: u64, name: &str| sumi_exchange::program::Program {
        id,
        title: name.into(),
        bundle: format!("org.{name}"),
        directory: format!("{name}{id}.app"),
        home: false,
        problem: String::new(),
        available: true,
    };
    let mut l = Launcher::default();
    let mut changed = p(3, "Editor");
    changed.available = false;
    l.refresh(vec![p(2, "Notes"), p(1, "Notes"), changed]);
    l.insert("NOTES");
    assert_eq!(l.chosen(), None);
    l.step(1);
    let id = l.chosen().unwrap();
    l.refresh(vec![p(1, "Notes"), p(2, "Notes")]);
    assert_eq!(l.chosen(), Some(id));
    l.refresh(vec![p(5, "Notes")]);
    assert_eq!(l.chosen(), None);
    l.step(1);
    assert_eq!(l.chosen(), Some(5));
    l.insert(" /tmp; anything");
    assert_eq!(l.chosen(), None);
    l.reset();
    l.insert("org.notes");
    assert_eq!(l.chosen(), Some(5));
}
#[test]
fn launcher_scrolls_eight_rows_and_refuses_unavailable_programs() {
    use sumi_exchange::program::Program;
    let mut l = Launcher::default();
    l.refresh(
        (1..=12)
            .map(|id| Program {
                id,
                title: format!("App{id:02}"),
                directory: format!("App{id:02}.app"),
                bundle: format!("org.app{id}"),
                home: false,
                problem: String::new(),
                available: id != 12,
            })
            .collect(),
    );
    l.step(-1);
    assert_eq!(l.chosen(), None);
    assert_eq!(l.visible().count(), 8);
    assert_eq!(l.height(), 320);
    let mut pixels = vec![0; (Launcher::WIDTH * Launcher::HEIGHT) as usize];
    l.paint(&mut pixels, &mut Default::default(), &Default::default())
        .unwrap();
}
fn model(n: u64) -> Bar {
    let mut bar = Bar::new(1);
    bar.workspace(Workspace {
        generation: 1,
        desktop: 2,
        count: 4,
        active: 3,
    })
    .unwrap();
    let items = (1..=n)
        .rev()
        .map(|id| Item {
            id,
            desktop: if id == 2 { 1 } else { 2 },
            state: sumi_proto::window::NORMAL,
            title: Some(format!("Document {id}")),
            x: 0,
            y: 0,
            w: 240,
            h: 120,
            visible: true,
            app: None,
            process: None,
        })
        .collect();
    bar.windows(Windows {
        generation: 1,
        revision: 1,
        reason: SNAPSHOT,
        items,
    })
    .unwrap();
    bar
}
#[test]
fn shared_bounds_keep_creation_order_and_fixed_buttons() {
    let bar = model(6);
    let bounds = bar.layout(1280);
    assert_eq!(
        bounds
            .parts
            .iter()
            .filter_map(|p| if let Target::Window(n) = p.target {
                Some(n)
            } else {
                None
            })
            .collect::<Vec<_>>(),
        [1, 3, 4, 5, 6]
    );
    for part in &bounds.parts {
        let r = part.rect;
        assert_eq!(bounds.hit(r.x, r.y), Some(part.target));
        assert_eq!(
            bounds.hit(r.x + r.w as i32 - 1, r.y + r.h as i32 - 1),
            Some(part.target)
        );
        assert_ne!(bounds.hit(r.x - 1, r.y), Some(part.target));
    }
    assert_eq!(bounds.hit(-1, 4), None);
    assert_eq!(bounds.hit(4, 30), None);
    assert_eq!(bounds.clock, model(0).layout(1280).clock);
}
#[test]
fn press_and_release_must_identify_the_same_live_window() {
    let mut b = model(4);
    let t = Target::Window(3);
    b.press(Some(t), 1);
    assert!(b.release(Some(Target::Window(1)), 1).is_none());
    b.press(Some(t), 1);
    let Some(Action::Manage(q)) = b.release(Some(t), 1) else {
        panic!()
    };
    assert_eq!((q.operation, q.target, q.value), (SET_STATE, 3, MINIMIZED));
    b.press(Some(t), 1);
    b.windows(Windows {
        generation: 1,
        revision: 2,
        reason: UPDATE,
        items: vec![],
    })
    .unwrap();
    assert!(b.release(Some(t), 1).is_none());
    assert!(
        b.windows(Windows {
            generation: 1,
            revision: 1,
            reason: SNAPSHOT,
            items: vec![]
        })
        .is_err()
    );
    assert!(
        b.workspace(Workspace {
            generation: 2,
            desktop: 1,
            count: 4,
            active: 0
        })
        .is_err()
    );
}
#[test]
fn overflow_scrolls_without_changing_tray_or_clock_and_recovers() {
    let mut b = model(8);
    let old = b.layout(640);
    b.press(Some(Target::Next), 1);
    assert_eq!(b.release(Some(Target::Next), 1), Some(Action::Redraw));
    let new = b.layout(640);
    assert_ne!(old.parts, new.parts);
    assert_eq!(old.clock, new.clock);
    assert_eq!(old.tray, new.tray);
    for width in [168, 216, 320, 500, 640, 1280, 1920] {
        let l = b.layout(width);
        let mut past = 0;
        for p in &l.parts {
            assert!(p.rect.x >= past && p.rect.w > 0);
            past = p.rect.x + p.rect.w as i32;
        }
        assert!(
            past <= l.tray.x
                && l.tray.x + l.tray.w as i32 <= l.clock.x
                && l.clock.x + l.clock.w as i32 <= width as i32
        );
    }
    b.windows(Windows {
        generation: 1,
        revision: 2,
        reason: RESYNC,
        items: vec![],
    })
    .unwrap();
    assert!(
        b.layout(640)
            .parts
            .iter()
            .all(|p| !matches!(p.target, Target::Window(_)))
    );
}
#[test]
fn clock_and_paint_use_real_time_and_only_the_given_strip() {
    let mut pixels = vec![0x123456; 1280 * 30 + 1];
    let b = model(5);
    assert_eq!(
        clock("guest", 0, &sumi_tz::Rule::UTC),
        "guest · Thu 1 Jan · 00:00"
    );
    b.paint(
        &b.layout(1280),
        &mut pixels[..1280 * 30],
        &mut sumi_gfx::text::Text::default(),
        &Default::default(),
        "guest · Thu 1 Jan · 00:00",
    )
    .unwrap();
    assert_eq!(pixels[1280 * 30], 0x123456);
    assert_eq!(
        pixels[1280],
        sumi_gfx::Color::rgb(sumi_gfx::appearance::Theme::SYSTEM.light).premultiplied()
    );
}

#[test]
fn text_typed_before_the_list_picks_from_the_list_that_comes() {
    use sumi_exchange::program::Program;
    let app = |id, title: &str, available| Program {
        id,
        title: title.into(),
        directory: format!("{title}.app"),
        bundle: format!("org.{title}"),
        home: true,
        problem: String::new(),
        available,
    };
    let half = || vec![app(1, "Glaze", true), app(2, "Paper", false)];
    let whole = || vec![app(1, "Glaze", true), app(3, "Paper", true)];
    let mut l = Launcher::default();
    l.refresh(half());
    assert_eq!(l.chosen(), Some(1));

    // No old row is shown or can be started, whatever is typed.
    l.open();
    assert_eq!((l.chosen(), l.visible().count()), (None, 0));
    l.insert("pap");
    l.toggle_details();
    l.step(1);
    assert_eq!((l.chosen(), l.visible().count()), (None, 0));
    let mut pixels = vec![0; (Launcher::WIDTH * Launcher::HEIGHT) as usize];
    l.paint(&mut pixels, &mut Default::default(), &Default::default())
        .unwrap();

    // A list that was asked for before the opening may still come first.
    l.refresh(half());
    assert_eq!((l.chosen(), l.visible().count()), (None, 0));
    l.insert("er");
    l.refresh(whole());
    l.listed();
    assert_eq!((l.query.as_str(), l.chosen()), ("paper", Some(3)));

    // Without text the first app is chosen, also if it has a new key.
    l.open();
    l.refresh(vec![app(4, "Glaze", true), app(3, "Paper", true)]);
    l.listed();
    assert_eq!(l.chosen(), Some(4));
}

#[test]
fn launcher_context_never_retargets_a_removed_installation() {
    use sumi_exchange::program::Program;
    let row = |id| Program {
        id,
        title: "Edit".into(),
        bundle: "org.edit".into(),
        directory: "Edit.app".into(),
        available: true,
        home: id == 2,
        problem: String::new(),
    };
    let mut l = Launcher::default();
    l.refresh(vec![row(1), row(2)]);
    l.point(14, 100, true);
    assert_eq!(l.details().unwrap().id, 2);
    assert_eq!(l.chosen(), Some(2));
    l.refresh(vec![row(1)]);
    assert!(l.details().is_none());
    assert!(l.selection(4).is_none());
    l.point(14, 70, false);
    assert_eq!(l.chosen(), Some(1));
    l.toggle_details();
    assert_eq!(l.details().unwrap().id, 1);
    l.refresh(vec![]);
    l.refresh(vec![row(3)]);
    assert!(l.selection(5).is_none());
    l.step(1);
    assert_eq!(l.chosen(), Some(3));
    l.reset();
    assert!(l.details().is_none());
}

#[test]
fn task_restore_is_invalid_after_a_workspace_move_or_state_change() {
    let mut bar = model(3);
    bar.items[2].state = MINIMIZED;
    let m = Menu::open(&bar, Target::Window(3)).unwrap();
    assert_eq!(m.choose(&bar), Some(bar.manage(3, ACTIVATE, 0)));
    bar.items[2].desktop = 1;
    assert_eq!(m.choose(&bar), None);
    bar.items[2].desktop = 2;
    bar.items[2].state = sumi_proto::window::NORMAL;
    assert_eq!(m.choose(&bar), None);
}

#[test]
fn tray_confirmation_covers_other_icons_until_dismissed() {
    use sumi_exchange::tray::Item;
    let item = Item {
        key: 1,
        label: "App".into(),
        icon: [0; 12],
    };
    let mut t = Tray::default();
    t.replace(vec![(1, item.clone()), (2, item)]);
    t.presented(t.revision());
    t.motion(110, 7);
    t.button(2, true);
    t.button(2, false);
    t.presented(t.revision());
    t.motion(138, 7);
    t.button(1, true);
    assert_eq!(t.button(1, false), None);
    assert_eq!(t.confirm, None);
}

/// The title and the words for it say what an app is. Its folder and its id say only who put it there.
#[test]
fn the_best_match_is_first_whoever_made_it() {
    use sumi_exchange::program::Program;
    let row = |id, title: &str, bundle: &str, directory: &str, home| Program {
        id,
        title: title.into(),
        bundle: bundle.into(),
        directory: directory.into(),
        available: true,
        home,
        problem: String::new(),
    };
    let suzuri = row(1, "Suzuri", "org.sumi.suzuri", "Suzuri.app", false);
    let first = |words: &str, others: &[Program]| {
        let mut l = Launcher::default();
        l.refresh([std::slice::from_ref(&suzuri), others].concat());
        l.search(words);
        l.chosen()
    };
    // Weaker ones, also one with the same title as the terminal.
    for title in ["Notes", "Suzuri"] {
        let folder = row(2, title, "org.a", "te.app", true);
        let id = row(3, title, "te.a", "A.app", false);
        assert_eq!(first("te", &[folder, id]), Some(1), "{title}");
    }
    // The beginning of a title goes before its middle, and all of it before the beginning.
    let middle = row(4, "A te", "org.b", "B.app", true);
    assert_eq!(first("te", &[middle]), Some(1));
    let whole = row(5, "te", "org.c", "C.app", true);
    assert_eq!(first("te", &[whole]), Some(5));
    // Among equal matches the terminal of the system is first. One that only says so is not.
    let equal = row(6, "Ant te", "org.d", "D.app", true);
    let prefix = row(7, "Team", "org.e", "E.app", true);
    assert_eq!(first("te", &[equal, prefix.clone()]), Some(1));
    assert_eq!(
        first("su", &[row(12, "Sub", "org.g", "G.app", false)]),
        Some(1)
    );
    let mut l = Launcher::default();
    l.refresh(vec![suzuri.clone(), prefix.clone()]);
    l.search("team");
    l.pick(0);
    l.toggle_favourite();
    l.search("te");
    assert!(l.pinned(7) && l.chosen() == Some(1));
    let false_ones = [
        row(8, "Ink", "org.sumi.suzuri", "Suzuri.app", true),
        row(9, "Ink", "org.sumi.suzuri", "Other.app", false),
    ];
    for other in false_ones {
        let mut l = Launcher::default();
        l.refresh(vec![other, prefix.clone()]);
        l.search("te");
        assert_eq!((l.chosen(), l.found().len()), (Some(7), 1));
    }
    // Others go by their title.
    let ink = |id, title| row(id, title, "org.f", &format!("F{id}.app"), true);
    assert_eq!(
        first("ink", &[ink(10, "Ink b"), ink(11, "Ink a")]),
        Some(11)
    );
}

#[test]
fn a_favourite_goes_first_only_among_equal_matches() {
    use sumi_exchange::program::Program;
    let row = |id, title: &str, directory: &str| Program {
        id,
        title: title.into(),
        bundle: "org.a".into(),
        directory: directory.into(),
        available: true,
        home: true,
        problem: String::new(),
    };
    let mut l = Launcher::default();
    l.refresh(vec![
        row(1, "Notes", "ink.app"),
        row(2, "An ink", "A.app"),
        row(3, "Ink b", "B.app"),
        row(4, "Ink c", "C.app"),
    ]);
    let order = |l: &Launcher| l.found().map(|app| app.id).collect::<Vec<_>>();
    l.search("ink");
    assert_eq!(order(&l), [3, 4, 2, 1]);
    for (favourite, then) in [(1, [3, 4, 2, 1]), (2, [3, 4, 2, 1]), (4, [4, 3, 2, 1])] {
        let at = order(&l).iter().position(|id| *id == favourite).unwrap();
        l.pick(at);
        l.toggle_favourite();
        l.search("in");
        l.search("ink");
        assert_eq!(order(&l), then, "{favourite}");
        l.unpin(favourite);
        l.search("in");
        l.search("ink");
    }
}

#[test]
fn favourites_follow_broker_keys_and_never_promote_a_reinstall() {
    use sumi_exchange::program::Program;
    let row = |id| Program {
        id,
        title: "Edit".into(),
        bundle: "org.edit".into(),
        directory: "Edit.app".into(),
        available: id != 4,
        home: id != 1,
        problem: String::new(),
    };
    let mut l = Launcher::default();
    let first = (7 << 32) | 1;
    let rotated = (7 << 32) | 2;
    l.refresh(vec![row(first)]);
    l.point(14, 75, true);
    l.toggle_pin();
    assert!(l.pinned(first));
    l.refresh(vec![row(rotated)]);
    assert!(!l.pinned(first) && l.pinned(rotated));
    assert!(l.details().is_none() && l.selection(10).is_none());
    l.refresh(vec![row((8 << 32) | 3)]);
    assert!(!l.pinned((8 << 32) | 3));
    let mut l = Launcher::default();
    l.refresh(vec![row(1), row(2)]);
    l.point(14, 100, true);
    l.point(26, 230, false);
    assert!(l.pinned(2));
    assert_eq!(l.chosen(), Some(2));
    l.reset();
    assert_eq!(l.visible().next().unwrap().1.id, 2);
    assert_eq!(l.chosen(), None);
    l.toggle_details();
    l.toggle_pin();
    assert!(!l.pinned(2));
    assert_eq!(l.details().unwrap().id, 2);
    l.toggle_pin();
    l.refresh(vec![row(1), row(3), row(4)]);
    assert!(!l.pinned(2) && !l.pinned(3));
    l.toggle_pin();
    assert!(l.selection(15).is_none());
    l.point(14, 130, true);
    l.toggle_pin();
    assert!(!l.pinned(4));
}

#[test]
fn tray_open_uses_the_confirmed_owner_even_over_another_icon() {
    use sumi_exchange::tray::{Item, Message};
    let mut t = Tray::default();
    t.replace(
        (1..=6)
            .map(|key| {
                (
                    u64::from(key),
                    Item {
                        key,
                        label: "Meter".into(),
                        icon: [0; 12],
                    },
                )
            })
            .collect(),
    );
    for i in 0..6 {
        t.presented(t.revision());
        t.motion(6 + 26 * i, 7);
        t.button(2, true);
        t.button(2, false);
        t.button(1, true);
        assert_eq!(t.button(1, false), None);
        t.presented(t.revision());
        t.paint(&mut [0; 4800], &mut Default::default(), &Default::default())
            .unwrap();
        t.motion(if i < 3 { 140 } else { 6 }, 7);
        t.button(1, true);
        assert_eq!(t.button(1, false), Some(Message::Activate(i as u64 + 1)));
        assert_eq!(t.button(1, false), None);
    }
}

#[test]
fn launcher_marks_visible_matches_and_repaints_replaced_rows() {
    use sumi_exchange::program::Program;
    let mut launcher = Launcher::default();
    let mut program = Program {
        id: 1,
        title: "İnTeRn".into(),
        directory: "Other.app".into(),
        bundle: "org.test".into(),
        home: false,
        available: true,
        problem: String::new(),
    };
    launcher.refresh(vec![program.clone()]);
    let mut pixels = vec![0; (Launcher::WIDTH * Launcher::HEIGHT) as usize];
    let mut text = Default::default();
    let theme = Default::default();
    launcher.paint(&mut pixels, &mut text, &theme).unwrap();
    let row = |pixels: &[u32]| pixels[49 * 500..79 * 500].to_vec();
    let plain = row(&pixels);
    let changes = |pixels: &[u32]| {
        row(pixels)
            .iter()
            .zip(&plain)
            .enumerate()
            .filter_map(|(i, (a, b))| (a != b).then_some(i % 500))
            .collect::<Vec<_>>()
    };
    launcher.insert(" tE ");
    launcher.paint(&mut pixels, &mut text, &theme).unwrap();
    let diff = changes(&pixels);
    assert!(!diff.is_empty() && diff.iter().all(|x| (46..253).contains(x)));
    launcher.reset();
    launcher.insert("other");
    launcher.paint(&mut pixels, &mut text, &theme).unwrap();
    let diff = changes(&pixels);
    assert!(!diff.is_empty() && diff.iter().all(|x| (261..482).contains(x)));
    launcher.reset();
    launcher.insert("te");
    program.id = 2;
    program.title = "Renamed".into();
    launcher.refresh(vec![program.clone()]);
    launcher.paint(&mut pixels, &mut text, &theme).unwrap();
    assert_eq!(launcher.chosen(), None);
    assert!(changes(&pixels).iter().any(|x| (261..482).contains(x)));
    program.id = 3;
    program.available = false;
    program.problem = "Broken".into();
    launcher.refresh(vec![program]);
    launcher.paint(&mut pixels, &mut text, &theme).unwrap();
    assert!(changes(&pixels).iter().any(|x| (18..38).contains(x)));
    assert_eq!(launcher.chosen(), None);
}

#[test]
fn path_rows_only_offer_review_and_cannot_retarget_after_refresh() {
    use sumi_exchange::program::{Message, Program};
    let mut l = Launcher::default();
    let command = |name: &str| Program::command(1, "/bin", name).unwrap();
    l.refresh(vec![command("echo")]);
    assert!(l.visible().next().is_none());
    l.terminal = true;
    l.refresh(vec![command("echo")]);
    l.insert("ec");
    assert_eq!(l.terminal_selection(4), l.selection(4));
    assert_eq!(l.chosen(), None);
    assert_eq!(
        l.selection(4),
        Some(Message::Terminal(4, Some("/bin/echo".into())))
    );
    l.toggle_details();
    l.toggle_pin();
    assert!(l.details().is_none() && !l.pinned(1 << 32));
    l.refresh(vec![command("echo2")]);
    assert_eq!(l.selection(5), None);
    assert_eq!(l.terminal_selection(5), None);
    l.step(1);
    assert_eq!(
        l.selection(6),
        Some(Message::Terminal(6, Some("/bin/echo2".into())))
    );
}

#[test]
fn same_named_bundle_and_command_require_an_explicit_choice() {
    use sumi_exchange::program::{Message, Program};
    let mut l = Launcher::default();
    l.terminal = true;
    l.refresh(vec![
        Program::command(1, "/bin", "edit").unwrap(),
        Program {
            id: 42,
            title: "Edit".into(),
            directory: "Edit.app".into(),
            bundle: "org.edit".into(),
            home: false,
            available: true,
            problem: String::new(),
        },
    ]);
    l.insert("edit");
    assert_eq!(l.selection(1), None);
    l.point(20, 66, false);
    assert_eq!(l.selection(2), Some(Message::Open(2, 42)));
    l.point(20, 92, true);
    assert!(l.details().is_none());
    assert_eq!(
        l.selection(3),
        Some(Message::Terminal(3, Some("/bin/edit".into())))
    );
}
#[test]
fn start_menu_is_grouped_and_never_uses_workspace_or_window_rows() {
    let mut bar = model(8);
    bar.launcher_relay = true;
    bar.terminal = true;
    let mut m = Menu::open(&bar, Target::Start).unwrap();
    assert_eq!(
        m.rows.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
        [
            "Terminal",
            "",
            "Launch…",
            "",
            "Lock",
            "Log out",
            "Shut down…"
        ]
    );
    m.step(1);
    assert_eq!(m.selected, 2);
    assert_eq!(m.choose(&bar), Some(Action::Launch));
    m.step(-1);
    assert_eq!(m.selected, 0);
    assert!(m.click(&bar, 40, 30, true).is_none());
    assert!(m.click(&bar, 40, 30, false).is_none());
}
#[test]
fn editor_default_uses_system_installation_only_and_respects_unpin() {
    use sumi_exchange::program::Program;
    let editor = |id, home| Program {
        id,
        home,
        available: true,
        title: "Sumi Edit".into(),
        bundle: "org.sumi.edit".into(),
        directory: "Edit.app".into(),
        problem: String::new(),
    };
    let mut launcher = Launcher::default();
    launcher.refresh(vec![editor(1, true), editor(2, false)]);
    assert_eq!(launcher.favourites(), [(2, "Sumi Edit".into())]);
    launcher.unpin(2);
    launcher.refresh(vec![editor(1, true), editor(2, false)]);
    assert!(launcher.favourites().is_empty());
}
#[test]
fn bar_reserves_only_the_presented_tray() {
    let mut bar = model(3);
    assert_eq!(bar.layout(1280).tray.w, 0);
    bar.tray_width = 56;
    let layout = bar.layout(1280);
    assert_eq!(layout.tray.w, 56);
    assert_eq!(layout.tray.x + 56 + 4, layout.clock.x);
}
#[test]
fn power_dialog_keeps_the_child_lease_and_clears_a_pending_press() {
    use sumi_exchange::program::SessionAction::*;
    let mut bar = model(3);
    bar.terminal = true;
    let mut m = Menu::open(&bar, Target::Start).unwrap();
    let height = m.height();
    m.step(-1);
    assert_eq!(m.choose(&bar), Some(Action::Power));
    m.click(&bar, 42, 38, true);
    m.dialog(
        "Shut down…".into(),
        vec![
            ("Shut down".into(), Action::Session(Shutdown)),
            ("Restart".into(), Action::Session(Restart)),
            ("Cancel".into(), Action::Redraw),
        ],
    );
    assert_eq!(height, m.height());
    assert_eq!(m.click(&bar, 42, 38, false), None);
    assert_eq!(m.choose(&bar), Some(Action::Session(Shutdown)));
    m.step(1);
    assert_eq!(m.choose(&bar), Some(Action::Session(Restart)));
    m.step(1);
    assert_eq!(m.choose(&bar), Some(Action::Redraw));
}
#[test]
fn confirmation_actions_have_a_title_seal_and_only_the_raised_buttons_are_live() {
    let mut bar = model(3);
    bar.terminal = true;
    bar.launcher_relay = true;
    bar.pins = (1, vec!["Editor".into()]);
    let mut m = Menu::open(&bar, Target::Start).unwrap();
    m.dialog(
        "Editor".into(),
        vec![
            (
                "Remove from Sumi menu".into(),
                Action::Favourite(1, 0, true),
            ),
            ("Cancel".into(), Action::Redraw),
        ],
    );
    let mut pixels = vec![0; (m.height() * Menu::WIDTH) as usize];
    m.paint(&mut pixels, &mut Default::default(), &Default::default())
        .unwrap();
    assert_eq!(
        pixels[12 * Menu::WIDTH as usize + 12],
        sumi_gfx::Color::rgb(sumi_style::SEAL).premultiplied()
    );
    assert_eq!(m.click(&bar, 5, 39, true), None);
    assert_eq!(m.click(&bar, 5, 39, false), None);
    assert_eq!(m.click(&bar, 90, 120, true), None);
    assert_eq!(m.click(&bar, 90, 120, false), Some(Action::Redraw));
}

#[test]
fn unchanged_empty_pins_are_republished_after_every_scan() {
    let mut launcher = Launcher::default();
    for _ in 0..2 {
        launcher.refresh(vec![]);
        assert_eq!(launcher.pin_update(true, &[]), None);
        assert_eq!(launcher.pin_update(false, &[]), Some(vec![]));
        assert_eq!(launcher.pin_update(false, &[]), None);
    }
}

#[test]
fn every_installed_row_can_be_pinned_and_reached_in_the_menu() {
    use sumi_exchange::program::{COUNT, Program};
    let mut launcher = Launcher::default();
    launcher.refresh(
        (1..=COUNT)
            .map(|id| Program {
                id: id as u64,
                title: format!("App{id:03}"),
                directory: format!("App{id}.app"),
                bundle: format!("org.example.app{id}"),
                available: true,
                home: false,
                problem: String::new(),
            })
            .collect(),
    );
    for id in 1..=COUNT {
        launcher.reset();
        launcher.insert(&format!("App{id:03}"));
        launcher.toggle_details();
        launcher.toggle_pin();
        assert!(launcher.pinned(id as u64), "pin {id}");
    }
    let names = launcher
        .favourites()
        .into_iter()
        .map(|(_, label)| label)
        .collect();
    let msg = sumi_exchange::program::Menu::Pins(1, names);
    let bytes = msg.encode().unwrap();
    let sumi_exchange::program::Menu::Pins(rev, names) =
        sumi_exchange::program::Menu::decode(&bytes).unwrap()
    else {
        panic!()
    };
    let mut bar = model(3);
    bar.terminal = true;
    bar.launcher_relay = true;
    bar.pins = (rev, names);
    let mut menu = Menu::open(&bar, Target::Start).unwrap();
    for index in 0..COUNT {
        menu.step(1);
        assert_eq!(
            menu.choose(&bar),
            Some(Action::Favourite(1, index as u16, false))
        );
        assert!(menu.selected < menu.visible_end());
    }
}

#[test]
fn chooser_frames_begin_with_content_and_fit_the_visible_rows() {
    assert_eq!((Launcher::WIDTH, Launcher::HEIGHT), (500, 320));
    assert_eq!((Switcher::WIDTH, Switcher::HEIGHT), (400, 162));
    let mut chooser = Switcher::default();
    for n in [1, 4, 7, 8] {
        let bar = model(n);
        chooser.begin(&bar);
        assert_eq!(chooser.height(), 8 + 22 * (n.min(7) as u32));
        let mut pixels = vec![0; 400 * 162];
        chooser
            .paint(
                &bar,
                &mut pixels,
                &mut Default::default(),
                &Default::default(),
            )
            .unwrap();
        let y = 4 + 22 * chooser.index;
        assert_eq!(pixels[(y + 1) * 400 + 5] & 0x00ffffff, 0x4a4a47);
    }
}

#[test]
fn launcher_filter_shrinks_frame_and_hit_testing_tracks_row_boundaries() {
    use sumi_exchange::program::Program;
    let mut launch = Launcher::default();
    launch.terminal = true;
    launch.refresh(
        (1..=4)
            .map(|id| Program {
                id,
                title: format!("Item{id}"),
                bundle: format!("org.app{id}"),
                directory: format!("Item{id}.app"),
                home: false,
                problem: String::new(),
                available: true,
            })
            .collect(),
    );
    assert_eq!(launch.height(), 200);
    launch.point(40, 78, false);
    assert_eq!(launch.chosen(), Some(1));
    launch.point(40, 79, false);
    assert_eq!(launch.chosen(), Some(2));
    launch.point(40, 169, false);
    assert_eq!(launch.chosen(), Some(2));
    launch.insert("item3");
    assert_eq!(launch.height(), 110);
    launch.toggle_details();
    assert_eq!(launch.height(), 300);
    launch.toggle_details();
    launch.insert("absent");
    assert_eq!(launch.height(), 110);
    assert_eq!(launch.terminal_selection(5), None);
}
