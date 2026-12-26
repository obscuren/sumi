use super::*;

/// So many milliseconds after T.
pub(super) fn ms(n: u64) -> u64 {
    T + n * MS
}
/// Another surface of the program of `parent`: its dialog, or its menu.
pub(super) fn child(d: &mut Desk, l: &AttachedDesktop, id: u64, parent: u64, role: u8) {
    let mut geometry = Geometry::new((l.width, l.height), 200, 100).unwrap();
    geometry.policy = true;
    geometry.relative = Some(crate::family::Relative {
        parent,
        role,
        modal: role == sumi_proto::window::DIALOG,
    });
    let image = Image {
        surface: id,
        commit: 1,
        geometry,
    };
    d.publish(l, image, "Child", vec![0; 200 * 100]).unwrap();
}
pub(super) fn dialog(d: &mut Desk, l: &AttachedDesktop, id: u64, parent: u64) {
    child(d, l, id, parent, sumi_proto::window::DIALOG);
}
/// The rest of `exit` and Return after its `e`, from `from` on.
pub(super) fn xit(d: &mut Desk, l: &AttachedDesktop, from: u64) -> Vec<(u64, u16)> {
    let rest = EXIT[1..].iter().enumerate();
    rest.flat_map(|(i, &code)| key(d, l, ms(from + 50 * i as u64), 0, code))
        .collect()
}
pub(super) fn show_at(d: &mut Desk, l: &AttachedDesktop, at: u64) {
    d.clock(ms(at));
    present(d, l);
    assert!(d.take_kept(ms(at)).is_none());
}

/// It opens by itself, and is drawn between two keys of a line.
#[test]
fn a_window_that_opens_and_shows_between_two_keys_gets_nothing_of_the_line() {
    let (mut d, l) = desk();
    assert_eq!(key(&mut d, &l, ms(0), 0, 8), [(OLD, 8)]);
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 20);
    assert!(d.focused(SIDE));
    assert_eq!(xit(&mut d, &l, 50), []);
    assert!(d.take_dropped(ms(700)));
    assert_eq!(key(&mut d, &l, ms(700), 0, 6), [(SIDE, 6)]);

    // The person has chosen a covered window, and then the other one opens.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    d.clock(ms(100));
    answer(&mut d, &l, NEW).unwrap();
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 120);
    assert_eq!(exit(&mut d, &l, ms(150), 0), []);
    assert_eq!(key(&mut d, &l, ms(850), 0, 6), [(SIDE, 6)]);
}

/// The same while the switcher has still to answer, and then it refuses.
#[test]
fn a_window_that_comes_before_a_refused_switch_is_not_what_was_chosen() {
    let (mut d, l) = desk();
    choose(&mut d, &l);
    d.clock(ms(100));
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 120);
    assert!(answer(&mut d, &l, 77).is_err());
    assert_eq!(exit(&mut d, &l, ms(150), 0), []);
    assert_eq!(key(&mut d, &l, ms(850), 0, 6), [(SIDE, 6)]);
}

/// A person who has typed nothing for half a second notices nothing.
#[test]
fn a_change_long_after_the_last_key_begins_no_pause() {
    let (mut d, l) = desk();
    assert_eq!(key(&mut d, &l, ms(0), 0, 8), [(OLD, 8)]);
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 20);
    assert_eq!(exit(&mut d, &l, ms(500), 0), exit_in(SIDE));
    d.clock(ms(1000));
    d.remove_surface(SIDE);
    show_at(&mut d, &l, 1020);
    assert_eq!(exit(&mut d, &l, ms(1200), 0), exit_in(OLD));
    assert_eq!(d.dropped_deadline(), u64::MAX);
}

/// The shortcut for the desktop that is in front already builds it again. The window
/// that waits for its frame still waits.
#[test]
fn the_desktop_in_front_picked_again_brings_no_keys_to_an_unseen_window() {
    let (mut d, l) = desk();
    small(&mut d, &l, SIDE);
    d.seat_input(&l, &at(1, ms(0), &[(0x1e, 1, SUPER), (0x1e, 0, SUPER)]));
    assert_eq!(d.keys(), Some(OLD));
    show_at(&mut d, &l, 20);
    assert!(d.focused(SIDE));
}

/// Desktop 2 and back brings the new window to the front, and the keys wait for it.
/// But its program does not hear of them before the first frame.
#[test]
fn a_window_that_nobody_has_seen_does_not_hear_that_it_has_the_keys() {
    let (mut d, l) = desk();
    small(&mut d, &l, SIDE);
    let two = [(0x1f, 1, SUPER), (0x1f, 0, SUPER)];
    let one = [(0x1e, 1, SUPER), (0x1e, 0, SUPER)];
    d.seat_input(&l, &at(1, ms(0), &two));
    // This frame has nothing of the window.
    present(&mut d, &l);
    let routes = d.seat_input(&l, &at(1, ms(10), &one));
    assert!(d.keys() == Some(SIDE) && !d.focused(SIDE));
    let told = routes.iter().filter(|(id, _)| *id == SIDE);
    let mut told = told.flat_map(|(_, r)| &r.actions);
    assert!(!told.any(|a| matches!(a, Action::Focus(true))));
    assert_eq!(exit(&mut d, &l, ms(50), 0), []);
    present(&mut d, &l);
    assert_eq!(presses(d.take_kept(ms(400))), exit_in(SIDE));
}

/// The new window takes the keys and goes again before the first one has heard of
/// it. What was down there has to end.
#[test]
fn a_window_that_has_the_keys_back_at_once_hears_what_it_lost() {
    let (mut d, l) = desk();
    assert_eq!(
        presses(d.seat_input(&l, &at(1, ms(0), &[(8, 1, 0)]))).len(),
        1
    );
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 20);
    d.remove_surface(SIDE);
    show_at(&mut d, &l, 40);
    assert!(d.keys() == Some(OLD));
    assert!(d.take_reset(OLD).is_some_and(|r| r.keys));
}

/// The window has its first frame. Its program hears of the keys before a key of
/// the same message of the seat, or it would drop that one.
#[test]
fn a_program_hears_of_its_keys_before_the_first_of_them() {
    let (mut d, l) = desk();
    small(&mut d, &l, SIDE);
    d.clock(ms(0));
    present(&mut d, &l);
    let mut heard = Vec::new();
    for (id, route) in d.seat_input(&l, &at(1, ms(10), &tap(8))) {
        for a in route.actions {
            match a {
                Action::Focus(on) => heard.push((id, on)),
                Action::Input(_) => assert_eq!(heard.last(), Some(&(SIDE, true))),
                _ => {}
            }
        }
    }
    assert_eq!(heard, [(SIDE, true)]);
}

/// A click and a shortcut are for the window that the person sees.
#[test]
fn while_a_window_waits_the_person_acts_on_the_one_in_view() {
    let (mut d, l) = desk();
    small(&mut d, &l, SIDE);
    // Super+M puts one away.
    d.seat_input(&l, &at(1, ms(0), &[(0x10, 1, SUPER), (0x10, 0, SUPER)]));
    let there = |d: &Desk, id| {
        let s = d.scene.as_ref().unwrap();
        s.layers.iter().any(|l| l.image.surface == id)
    };
    assert!(there(&d, SIDE) && !there(&d, OLD));

    // In the place of the new window, where the person sees the other one.
    let (mut d, l) = desk();
    small(&mut d, &l, SIDE);
    point(&mut d, 900, 100);
    d.seat_input(&l, &batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]));
    assert!(d.keys() != Some(SIDE));

    // A click in the window in view chooses it, so it keeps the keys.
    let (mut d, l) = desk();
    small(&mut d, &l, SIDE);
    point(&mut d, 100, 100);
    d.seat_input(&l, &batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]));
    show_at(&mut d, &l, 20);
    assert!(d.focused(OLD) && d.shown_to_user(SIDE));

    // The menu of the window in view goes when the other one has the keys.
    let (mut d, l) = desk();
    small(&mut d, &l, SIDE);
    d.seat_input(&l, &at(1, ms(0), &[(0x29, 1, SUPER), (0x29, 0, SUPER)]));
    assert!(d.menu_open());
    show_at(&mut d, &l, 20);
    assert!(d.focused(SIDE) && !d.menu_open());
}

/// Until the person can see the new window, the keys stay where they are.
#[test]
fn a_window_that_nobody_has_seen_leaves_the_keys_where_they_are() {
    let (mut d, l) = desk();
    assert_eq!(key(&mut d, &l, ms(0), 0, 8), [(OLD, 8)]);
    small(&mut d, &l, SIDE);
    assert!(d.focused(OLD) && !d.focused(SIDE));
    assert_eq!(xit(&mut d, &l, 50), exit_in(OLD)[1..]);
    assert_eq!(d.dropped_deadline(), u64::MAX);
    // A key that is down belongs to it, too.
    let hold = |value| at(1, ms(300), &[(4, value, 0)]);
    assert_eq!(keys_of(d.seat_input(&l, &hold(1))), [(OLD, 4, 1)]);
    assert_eq!(keys_of(d.seat_input(&l, &hold(2))), [(OLD, 4, 2)]);
    show_at(&mut d, &l, 310);
    assert!(d.focused(SIDE));
    assert_eq!(keys_of(d.seat_input(&l, &hold(2))), []);
    assert_eq!(keys_of(d.seat_input(&l, &hold(0))), []);
}

/// It opens windows and takes them away before they are drawn.
#[test]
fn windows_that_nobody_ever_sees_keep_no_key_from_the_person() {
    let (mut d, l) = desk();
    let mut given = 0;
    for i in 0..600 {
        let id = 1000 + i;
        small(&mut d, &l, id);
        given += key(&mut d, &l, ms(1000 * i), 0, 8).len();
        d.remove_surface(id);
        given += key(&mut d, &l, ms(1000 * i + 100), 0, 40).len();
    }
    assert_eq!(given, 1200);
    // Nothing waits for a window that is gone.
    assert!(d.scene.unwrap().layers.coming.iter().all(Option::is_none));
}

/// What the bar does with another window: it puts it away, or on another desktop.
fn bar_does(d: &mut Desk, l: &AttachedDesktop, target: u64, operation: u8, value: u8) {
    let q = Manage {
        operation,
        value,
        ..activate(target)
    };
    let rights = budget::grants(Component::Panel);
    d.manage_by(BAR, l, rights, 1, &q, Ok(())).unwrap();
}
/// Two windows open before a frame shows the first, and then the second one is not there
/// any more. The first one is on top, so the old one gets nothing from its frame on.
#[test]
fn a_window_waits_for_its_own_frame_whatever_becomes_of_a_later_one() {
    use sumi_proto::window::desktop::{MINIMIZED, MOVE_TO, SET_STATE};
    for how in 0..7 {
        let (mut d, l) = desk();
        assert_eq!(key(&mut d, &l, ms(0), 0, 8), [(OLD, 8)]);
        small(&mut d, &l, SIDE);
        // How 5: the frame with the first one alone comes when the second is there.
        let mut pixels = vec![0; (l.stride * l.height) as usize];
        let early = (how == 5).then(|| d.paint(&l, &mut pixels).unwrap().unwrap());
        small(&mut d, &l, 31);
        assert_eq!(key(&mut d, &l, ms(5), 0, 27), [(OLD, 27)]);
        let mut to = SIDE;
        match how {
            0 => d.remove_surface(31),
            1 => bar_does(&mut d, &l, 31, SET_STATE, MINIMIZED),
            2 => bar_does(&mut d, &l, 31, MOVE_TO, 3),
            // It goes when its frame is on its way.
            3 => {
                let frame = d.paint(&l, &mut pixels).unwrap().unwrap();
                d.remove_surface(31);
                ack(&mut d, frame, true);
                assert_ne!(d.keys(), Some(OLD));
            }
            // It is the first one that goes.
            4 => {
                d.remove_surface(SIDE);
                to = 31;
            }
            5 => {
                ack(&mut d, early.unwrap(), true);
                assert!(d.focused(SIDE));
                to = 31;
            }
            // Both stay.
            _ => to = 31,
        }
        show_at(&mut d, &l, 20);
        assert_eq!(xit(&mut d, &l, 50), [], "{how}");
        assert_eq!(exit(&mut d, &l, ms(5000), 0), exit_in(to), "{how}");
    }
}

/// Nobody has seen the new windows, so none of them has the keys when the old one goes or
/// while a notice covers the last one.
#[test]
fn windows_that_nobody_has_seen_take_no_keys() {
    let (mut d, l) = desk();
    small(&mut d, &l, SIDE);
    small(&mut d, &l, 31);
    d.remove_surface(OLD);
    assert_eq!(d.keys(), Some(NEW));
    show_at(&mut d, &l, 20);
    assert!(d.focused(31));

    let (mut d, l) = desk();
    small(&mut d, &l, SIDE);
    let mut geometry = Geometry::new((l.width, l.height), 200, 160).unwrap();
    (geometry.role, geometry.bare) = (sumi_proto::window::desktop::OVERLAY, true);
    geometry.policy = true;
    geometry.content = Rect {
        x: 824,
        y: 10,
        w: 200,
        h: 160,
    };
    let image = Image {
        surface: 40,
        commit: 1,
        geometry,
    };
    d.publish(&l, image, "Notice", vec![0; 200 * 160]).unwrap();
    show_at(&mut d, &l, 20);
    assert!(d.focused(OLD) && !d.visible(SIDE));
    d.remove_surface(40);
    show_at(&mut d, &l, 40);
    assert!(d.focused(SIDE));
}

/// The same again and again: it opens one more and takes it away, before a frame or
/// while one is on its way.
#[test]
fn a_program_that_opens_and_closes_windows_leaves_no_keys_behind_the_front() {
    for late in [false, true] {
        let (mut d, l) = desk();
        assert_eq!(key(&mut d, &l, ms(0), 0, 8), [(OLD, 8)]);
        small(&mut d, &l, SIDE);
        for i in 0..100 {
            let (id, now) = (1000 + i, 1000 * (i + 1));
            small(&mut d, &l, id);
            let mut pixels = vec![0; (l.stride * l.height) as usize];
            let frame = late.then(|| d.paint(&l, &mut pixels).unwrap().unwrap());
            d.remove_surface(id);
            d.clock(ms(now));
            match frame {
                Some(frame) => ack(&mut d, frame, true),
                None => present(&mut d, &l),
            }
            let got = exit(&mut d, &l, ms(now + 5), 0);
            let front = if late { vec![] } else { exit_in(SIDE) };
            assert_eq!(got, front, "{i}");
        }
        show_at(&mut d, &l, 200_000);
        assert_eq!(exit(&mut d, &l, ms(201_000), 0), exit_in(SIDE));
    }
}

/// Super+Space while a window waits. The launcher does not come, and the person lets
/// it be. The window on top is not left without the keys.
#[test]
fn a_launcher_that_never_comes_leaves_no_keys_behind_the_front() {
    for again in [false, true] {
        let (mut d, l) = desk();
        bind_launcher(&mut d);
        small(&mut d, &l, SIDE);
        let call = [(SPACE, 1, SUPER), (SPACE, 0, SUPER)];
        d.seat_input(&l, &at(1, ms(10), &call));
        if again {
            show_at(&mut d, &l, 20);
        }
        d.seat_input(&l, &at(1, ms(30), &call));
        show_at(&mut d, &l, 40);
        let front = d.presented.unwrap().layers.top().unwrap().image.surface;
        let top = d.scene.unwrap().layers.iter().last().unwrap().image.surface;
        assert_eq!(front, top);
        let got = exit(&mut d, &l, ms(5000), 0);
        assert!(got == exit_in(front) || got.is_empty(), "{got:?}");
    }
}

/// A window of another program goes by itself in the middle of a line.
#[test]
fn a_line_that_began_in_a_window_does_not_end_in_the_next_one() {
    for close in 0..4 {
        let (mut d, l) = desk();
        small(&mut d, &l, SIDE);
        present(&mut d, &l);
        assert_eq!(key(&mut d, &l, ms(1000), 0, 8), [(SIDE, 8)]);
        if close == 1 {
            // Ctrl+W, which its program knows.
            let w = [(0x1a, 1, 1), (0x1a, 0, 1)];
            assert_eq!(presses(d.seat_input(&l, &at(1, ms(1050), &w))).len(), 1);
        } else if close > 1 {
            let events = at(1, ms(1050), &CLOSE);
            assert_eq!(closes(&d.seat_input(&l, &events)), [SIDE]);
        }
        d.clock(ms(1060));
        d.remove_surface(SIDE);
        assert!(d.keys() == Some(OLD) && d.visible(OLD));
        if close == 3 {
            // Pressed before the window was gone, and read after it.
            assert_eq!(key(&mut d, &l, ms(1055), ms(1060), 27), []);
        }
        show_at(&mut d, &l, 1070);
        assert_eq!(xit(&mut d, &l, 1080), [], "{close}");
        assert_eq!(key(&mut d, &l, ms(1730), 0, 6), [(OLD, 6)]);
    }
}

/// The same program could read all of the line anyway.
#[test]
fn a_dialog_and_its_own_window_share_a_line() {
    let (mut d, l) = desk();
    assert_eq!(key(&mut d, &l, ms(0), 0, 8), [(OLD, 8)]);
    dialog(&mut d, &l, 40, OLD);
    assert!(d.keys() == Some(40) && !d.focused(40));
    show_at(&mut d, &l, 20);
    assert!(d.focused(40));
    assert_eq!(key(&mut d, &l, ms(50), 0, 27), [(40, 27)]);
    d.clock(ms(60));
    d.remove_surface(40);
    assert_eq!(key(&mut d, &l, ms(100), 0, 12), [(OLD, 12)]);
    // What is typed before the dialog shows is for nobody, and a pause follows.
    dialog(&mut d, &l, 41, OLD);
    assert_eq!(key(&mut d, &l, ms(150), 0, 23), []);
    show_at(&mut d, &l, 200);
    assert_eq!(key(&mut d, &l, ms(250), 0, 40), []);
    assert!(d.take_dropped(ms(750)));
    assert_eq!(key(&mut d, &l, ms(750), 0, 6), [(41, 6)]);
    // Neither if windowd reads it when the dialog has shown.
    d.clock(ms(1900));
    d.remove_surface(41);
    dialog(&mut d, &l, 42, OLD);
    show_at(&mut d, &l, 2000);
    assert_eq!(key(&mut d, &l, ms(1999), ms(2000), 40), []);

    // Two windows of one process, too.
    let (mut d, l) = desk();
    let owner = crate::observe::Owner {
        app: 1,
        pid: 53,
        uid: 1000,
    };
    d.owners.insert(OLD, owner);
    d.owners.insert(SIDE, owner);
    settle(&mut d);
    assert_eq!(key(&mut d, &l, ms(0), 0, 8), [(OLD, 8)]);
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 20);
    assert_eq!(key(&mut d, &l, ms(50), 0, 27), [(SIDE, 27)]);
    d.owners
        .insert(31, crate::observe::Owner { pid: 54, ..owner });
    small(&mut d, &l, 31);
    show_at(&mut d, &l, 70);
    assert_eq!(key(&mut d, &l, ms(100), 0, 12), []);
}

/// The first letter comes before Super is up. It ends the switch.
#[test]
fn a_letter_that_ends_the_switcher_does_not_let_the_rest_run() {
    let (mut d, l) = desk();
    let tab = [(SUPER_KEY, 1, SUPER), (TAB, 1, SUPER), (TAB, 0, SUPER)];
    d.seat_input(&l, &at(1, ms(0), &tab));
    let e = [(8, 1, SUPER), (8, 0, SUPER), (SUPER_KEY, 0, 0)];
    assert_eq!(presses(d.seat_input(&l, &at(1, ms(50), &e))), []);
    assert_eq!(xit(&mut d, &l, 100), []);
    assert!(d.take_dropped(ms(750)));
    assert_eq!(key(&mut d, &l, ms(750), 0, 6), [(OLD, 6)]);
    // Escape is meant for the switcher.
    let (mut d, l) = desk();
    d.seat_input(&l, &at(1, ms(0), &tab));
    let end = [(0x29, 1, SUPER), (0x29, 0, SUPER), (SUPER_KEY, 0, 0)];
    d.seat_input(&l, &at(1, ms(50), &end));
    assert_eq!(exit(&mut d, &l, ms(100), 0), exit_in(OLD));
}
/// Tab repeats while Super is down. No text is lost by that.
#[test]
fn the_repeats_of_a_shortcut_are_no_loss() {
    let (mut d, l) = desk();
    let tab = [
        (SUPER_KEY, 1, SUPER),
        (TAB, 1, SUPER),
        (TAB, 2, SUPER),
        (TAB, 0, SUPER),
        (SUPER_KEY, 0, 0),
    ];
    d.seat_input(&l, &at(1, ms(0), &tab));
    assert_eq!(exit(&mut d, &l, ms(100), 0), []);
    answer(&mut d, &l, NEW).unwrap();
    present(&mut d, &l);
    assert_eq!(presses(d.take_kept(ms(400))), exit_in(NEW));
    // The same for Super+Space and the launcher.
    let (mut d, l) = desk();
    bind_launcher(&mut d);
    let start = [(SPACE, 1, SUPER), (SPACE, 2, SUPER), (SPACE, 0, 0)];
    d.seat_input(&l, &at(1, ms(0), &start));
    show_launcher(&mut d, &l);
    assert_eq!(exit(&mut d, &l, ms(50), 0)[..4], exit_in(LAUNCHER)[..4]);
}

/// The bar is a program, and asks for the window a moment after the click.
#[test]
fn the_keys_after_a_click_on_the_bar_wait_for_what_the_bar_does() {
    let click = |ms: u64| {
        let mut b = batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]);
        b.input
            .events
            .iter_mut()
            .for_each(|e| e.time_ns = T + ms * MS);
        b
    };
    let clicked = || {
        let (mut d, l) = desk();
        publish_bar(&mut d, &l);
        present(&mut d, &l);
        point(&mut d, 500, l.height - 10);
        d.clock(ms(0));
        d.seat_input(&l, &click(0));
        (d, l)
    };
    let ask = |d: &mut Desk, l: &AttachedDesktop, q: &Manage| {
        let rights = budget::grants(Component::Panel);
        d.manage_by(BAR, l, rights, 1, q, Ok(())).unwrap();
    };
    let minimize = Manage {
        operation: sumi_proto::window::desktop::SET_STATE,
        value: sumi_proto::window::desktop::MINIMIZED,
        ..activate(OLD)
    };
    for q in [activate(NEW), minimize] {
        let (mut d, l) = clicked();
        assert_eq!(key(&mut d, &l, ms(50), 0, 8), []);
        d.clock(ms(100));
        ask(&mut d, &l, &q);
        let mut got = xit(&mut d, &l, 110);
        d.clock(ms(300));
        present(&mut d, &l);
        got.extend(presses(d.take_kept(ms(300))));
        assert_eq!(got, exit_in(NEW));
        assert_eq!(d.dropped_deadline(), u64::MAX);
    }
    // Another program brings a window meanwhile. That is not what the person clicked on.
    let (mut d, l) = clicked();
    assert_eq!(key(&mut d, &l, ms(50), 0, 8), []);
    d.clock(ms(100));
    let rights = budget::grants(Component::Panel);
    d.manage_by(77, &l, rights, 1, &activate(NEW), Ok(()))
        .unwrap();
    show_at(&mut d, &l, 105);
    assert_eq!(d.keys(), Some(NEW));
    assert_eq!(xit(&mut d, &l, 110), []);
    // The bar asks for something that moves no keys. It can still ask for more.
    let (mut d, l) = clicked();
    assert_eq!(key(&mut d, &l, ms(50), 0, 8), []);
    let maximize = Manage {
        operation: sumi_proto::window::desktop::SET_STATE,
        value: sumi_proto::window::MAXIMIZED,
        ..activate(OLD)
    };
    ask(&mut d, &l, &maximize);
    assert_eq!(d.kept_deadline(), T + LIMIT);
    // It does nothing. Then the window in front has them after two seconds.
    let (mut d, l) = clicked();
    assert_eq!(exit(&mut d, &l, ms(50), 0), []);
    assert_eq!(d.kept_deadline(), T + LIMIT);
    assert!(d.take_kept(T + LIMIT - 1).is_none());
    assert_eq!(presses(d.take_kept(T + LIMIT)), exit_in(OLD));
    assert_eq!(key(&mut d, &l, T + LIMIT + MS, 0, 6), [(OLD, 6)]);
    // The next key is read before the turn that gives them.
    let (mut d, l) = clicked();
    assert_eq!(exit(&mut d, &l, ms(50), 0), []);
    let got = key(&mut d, &l, T + LIMIT + MS, 0, 6);
    assert_eq!(got, [exit_in(OLD), vec![(OLD, 6)]].concat());
    // It counts from the click, also if windowd reads that late.
    let (mut d, l) = clicked();
    d.clock(ms(1500));
    d.seat_input(&l, &click(1000));
    assert_eq!(d.kept_deadline(), ms(1000) + LIMIT);
    // A window went just before the click, and no frame came since.
    let (mut d, l) = clicked();
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 5000);
    d.remove_surface(SIDE);
    d.seat_input(&l, &click(5000));
    assert_eq!(key(&mut d, &l, ms(5050), 0, 8), []);
    assert!(d.take_kept(ms(5000) + LIMIT).is_none());
    // Its menu opens.
    let (mut d, l) = clicked();
    assert_eq!(key(&mut d, &l, ms(50), 0, 0x51), []);
    d.clock(ms(100));
    child(&mut d, &l, 50, BAR, sumi_proto::window::POPUP);
    present(&mut d, &l);
    assert_eq!(presses(d.take_kept(ms(120))), [(50, 0x51)]);
    // The window in front goes, or another one opens, and the bar did nothing.
    for opens in [false, true] {
        let (mut d, l) = clicked();
        assert_eq!(key(&mut d, &l, ms(50), 0, 8), []);
        d.clock(ms(100));
        if opens {
            small(&mut d, &l, SIDE);
        } else {
            d.remove_surface(OLD);
        }
        show_at(&mut d, &l, 120);
        assert_eq!(xit(&mut d, &l, 150), [], "{opens}");
        let to = if opens { SIDE } else { NEW };
        assert_eq!(key(&mut d, &l, ms(800), 0, 6), [(to, 6)]);
    }
}

/// windowd is behind, and reads the line when another window is in front.
#[test]
fn a_line_that_is_read_late_is_not_for_a_window_that_came_meanwhile() {
    let late = ms(3000);
    for how in 0..3 {
        let (mut d, l) = desk();
        d.clock(ms(2500));
        match how {
            0 => small(&mut d, &l, SIDE),
            1 => d.remove_surface(OLD),
            // A program brings its own window forward.
            _ => {
                let rights = budget::grants(Component::Panel);
                d.manage_by(77, &l, rights, 1, &activate(NEW), Ok(()))
                    .unwrap();
            }
        }
        present(&mut d, &l);
        let to = if how == 0 { SIDE } else { NEW };
        assert!(d.keys() == Some(to));
        assert_eq!(exit(&mut d, &l, ms(0), late), [], "{how}");
        assert_eq!(key(&mut d, &l, ms(2499), late, 40), [], "{how}");
        assert_eq!(key(&mut d, &l, late + PAUSE, 0, 6), [(to, 6)], "{how}");
    }
    // The person saw it at 2500, although windowd heard of that at 3000.
    let (mut d, l) = desk();
    small(&mut d, &l, SIDE);
    d.clock(late);
    present(&mut d, &l);
    d.seen_at(ms(2500));
    assert_eq!(key(&mut d, &l, ms(2600), late, 8), [(SIDE, 8)]);
}

/// The same window, but the person chose another one before it came, and windowd reads
/// that late too. Then the keys are for the chosen one.
#[test]
fn a_choice_that_is_read_late_still_has_its_keys() {
    let late = ms(3000);
    let came = || {
        let (mut d, l) = desk();
        d.clock(ms(2500));
        small(&mut d, &l, SIDE);
        show_at(&mut d, &l, 2500);
        d.clock(late);
        (d, l)
    };
    let (mut d, l) = came();
    tab_at(&mut d, &l, ms(2000));
    assert_eq!(key(&mut d, &l, ms(2050), late, 8), []);
    answer(&mut d, &l, NEW).unwrap();
    present(&mut d, &l);
    let mut got = presses(d.take_kept(late));
    got.extend(key(&mut d, &l, ms(2100), late, 27));
    assert_eq!(got, [(NEW, 8), (NEW, 27)]);
    // With a click.
    let (mut d, l) = came();
    point(&mut d, 100, 100);
    let mut click = batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]);
    click
        .input
        .events
        .iter_mut()
        .for_each(|e| e.time_ns = ms(2000));
    d.seat_input(&l, &click);
    assert_eq!(key(&mut d, &l, ms(2050), late, 8), [(OLD, 8)]);
}

/// The app that the launcher started is what the person chose.
#[test]
fn the_app_of_the_launcher_takes_the_keys_from_its_first_frame_on() {
    let start = || {
        let (mut d, l) = desk();
        bind_launcher(&mut d);
        d.clock(ms(0));
        d.seat_input(&l, &at(1, ms(0), &[(SPACE, 1, SUPER), (SPACE, 0, 0)]));
        show_launcher(&mut d, &l);
        assert_eq!(key(&mut d, &l, ms(100), 0, 8), [(LAUNCHER, 8)]);
        assert_eq!(key(&mut d, &l, ms(150), 0, 40), []);
        d.detach_role(LAUNCHER);
        d.clock(ms(160));
        assert!(d.take_kept(ms(160)).is_none() && d.keys() == Some(OLD));
        (d, l)
    };
    let (mut d, l) = start();
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 200);
    assert_eq!(exit(&mut d, &l, ms(210), 0), exit_in(SIDE));
    // What is typed before it shows is not for the window that is there.
    let (mut d, l) = start();
    assert_eq!(key(&mut d, &l, ms(180), 0, 8), []);
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 200);
    assert_eq!(xit(&mut d, &l, 210), []);
    // Shift+Enter there starts something in a terminal.
    let (mut d, l) = in_launcher();
    let shift = sumi_proto::screen::mods::SHIFT;
    d.seat_input(&l, &at(1, ms(650), &[(40, 1, shift), (40, 0, shift)]));
    withdraw(&mut d);
    assert!(d.take_kept(ms(660)).is_none() && d.keys() == Some(OLD));
    assert_eq!(exit(&mut d, &l, ms(700), 0), []);
}

/// The window in front has gone, and nobody has seen the next one in front. But the person
/// clicks on another one, which is in view.
#[test]
fn a_click_on_a_window_in_view_gives_it_the_keys_at_once() {
    let (mut d, l) = desk();
    small(&mut d, &l, SIDE);
    let place = Rect {
        x: 860,
        y: 300,
        w: 160,
        h: 100,
    };
    publish(&mut d, &l, 32, place);
    show_at(&mut d, &l, 0);
    assert!(d.keys() == Some(32) && d.on_screen(OLD));
    d.remove_surface(32);
    assert!(d.take_kept(ms(900)).is_none());
    assert_eq!(d.keys(), Some(SIDE));
    let layers = d.scene.unwrap().layers;
    let old = layers.iter().find(|l| l.image.surface == OLD).unwrap();
    let old = old.image.geometry.content;
    point(&mut d, old.x + 5, old.y + 5);
    click(&mut d, &l, 950, 960);
    assert_eq!(d.keys(), Some(OLD));
    assert_eq!(exit(&mut d, &l, ms(1000), 0), exit_in(OLD));
}

/// The launcher is in front, and the person types into it.
pub(super) fn in_launcher() -> (Desk, AttachedDesktop) {
    let (mut d, l) = desk();
    bind_launcher(&mut d);
    d.clock(ms(0));
    d.seat_input(&l, &at(1, ms(0), &[(SPACE, 1, SUPER), (SPACE, 0, SUPER)]));
    show_launcher(&mut d, &l);
    assert_eq!(key(&mut d, &l, ms(600), 0, 8), [(LAUNCHER, 8)]);
    (d, l)
}
/// What hub.rs does in each turn with a launcher that is not open any more.
pub(super) fn withdraw(d: &mut Desk) {
    assert!(!d.choosing(LAUNCHER));
    d.detach_role(LAUNCHER);
}

/// It is like any other window then: the rest of the line is for nobody.
#[test]
fn a_launcher_that_goes_by_itself_leaves_no_line_to_the_window_behind() {
    for how in 0..5 {
        let (mut d, l) = in_launcher();
        d.clock(ms(620));
        let mut to = OLD;
        match how {
            // Its program ends.
            0 => d.remove_surface(LAUNCHER),
            // Its time is over.
            1 => {
                assert!(d.expire_chooser(u64::MAX).is_some());
                withdraw(&mut d);
            }
            // It gives the key back.
            2 => {
                d.unregister_controls(LAUNCHER);
                withdraw(&mut d);
            }
            3 => {
                let none = Hotkey {
                    generation: 1,
                    key: SPACE,
                    mods: SUPER,
                    action: 0,
                };
                d.bind_key(LAUNCHER, budget::grants(Component::Launcher), &none)
                    .unwrap();
                withdraw(&mut d);
            }
            // Another program opens a window. The launcher has no keys any more, so it
            // must not keep them from that one.
            _ => {
                small(&mut d, &l, SIDE);
                assert!(d.choosing(LAUNCHER));
                show_at(&mut d, &l, 620);
                withdraw(&mut d);
                to = SIDE;
            }
        }
        show_at(&mut d, &l, 630);
        assert_eq!(d.keys(), Some(to), "{how}");
        assert_eq!(xit(&mut d, &l, 650), [], "{how}");
        assert!(d.take_dropped(ms(1300)), "{how}");
        assert_eq!(key(&mut d, &l, ms(1300), 0, 6), [(to, 6)], "{how}");
    }
}

/// A dialog lies behind the launcher. Both go by themselves before a frame, and then
/// windowd reads a key that was pressed for the launcher.
#[test]
fn a_dialog_that_nobody_saw_in_front_hands_no_keys_on() {
    let (mut d, l) = desk();
    bind_launcher(&mut d);
    dialog(&mut d, &l, 50, OLD);
    show_at(&mut d, &l, 0);
    d.seat_input(&l, &at(1, ms(0), &[(SPACE, 1, SUPER), (SPACE, 0, SUPER)]));
    show_launcher(&mut d, &l);
    assert_eq!(key(&mut d, &l, ms(600), 0, 8), [(LAUNCHER, 8)]);
    for id in [LAUNCHER, 50] {
        d.clock(ms(2000));
        d.remove_surface(id);
        assert!(d.take_kept(ms(2000)).is_none());
    }
    assert_eq!(d.keys(), Some(OLD));
    assert!(d.shown_to_user(OLD));
    assert_eq!(key(&mut d, &l, ms(1500), ms(2010), 40), []);
    show_at(&mut d, &l, 2020);
    assert_eq!(key(&mut d, &l, ms(2600), 0, 6), [(OLD, 6)]);
}

/// The person closes it: with Escape, with Super, or with a click beside it.
#[test]
fn whoever_closes_the_launcher_types_on_at_once() {
    for how in 0..3 {
        let (mut d, l) = in_launcher();
        d.clock(ms(620));
        let mut close = match how {
            0 => at(1, ms(620), &tap(0x29)),
            1 => at(1, ms(620), &[(SPACE, 1, SUPER), (SPACE, 0, SUPER)]),
            _ => batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]),
        };
        let events = &mut close.input.events;
        events.iter_mut().for_each(|e| e.time_ns = ms(620));
        point(&mut d, 5, 5);
        d.seat_input(&l, &close);
        withdraw(&mut d);
        assert!(d.take_kept(ms(620)).is_none());
        assert_eq!(exit(&mut d, &l, ms(650), 0), exit_in(OLD), "{how}");
        assert_eq!(d.dropped_deadline(), u64::MAX);
    }
    // Its window comes when it is closed already.
    let (mut d, l) = desk();
    bind_launcher(&mut d);
    let keys = [
        (SPACE, 1, SUPER),
        (SPACE, 0, SUPER),
        (0x29, 1, 0),
        (0x29, 0, 0),
    ];
    d.seat_input(&l, &at(1, ms(600), &keys));
    map_launcher(&mut d, &l);
    assert!(d.take_kept(ms(600)).is_none());
    withdraw(&mut d);
    assert!(d.take_kept(ms(600)).is_none());
    assert_eq!(exit(&mut d, &l, ms(650), 0), exit_in(OLD));
    // windowd is behind, and reads the line before it takes the launcher away. That does
    // not read any more, so nobody has these keys.
    let (mut d, l) = in_launcher();
    let late = ms(700);
    d.clock(late);
    d.seat_input(&l, &at(1, ms(620), &tap(0x29)));
    for (i, code) in EXIT[..2].iter().enumerate() {
        let press = at(1, ms(630 + 10 * i as u64), &tap(*code));
        assert_eq!(presses(d.seat_input(&l, &press)), []);
    }
    withdraw(&mut d);
    assert_eq!(xit(&mut d, &l, 720), []);
    assert!(d.take_dropped(ms(1370)));
    assert_eq!(key(&mut d, &l, ms(1370), 0, 6), [(OLD, 6)]);
}

/// Enter in the menu of the bar starts a program, as it does in the launcher.
#[test]
fn what_enter_starts_in_the_menu_of_the_bar_takes_the_keys_from_its_first_frame_on() {
    let in_menu = |code| {
        let (mut d, l) = desk();
        publish_bar(&mut d, &l);
        present(&mut d, &l);
        point(&mut d, 500, l.height - 10);
        d.clock(ms(0));
        let mut click = batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]);
        let events = &mut click.input.events;
        events.iter_mut().for_each(|e| e.time_ns = ms(0));
        d.seat_input(&l, &click);
        child(&mut d, &l, 50, BAR, sumi_proto::window::POPUP);
        show_at(&mut d, &l, 20);
        assert_eq!(key(&mut d, &l, ms(600), 0, code), [(50, code)]);
        d.clock(ms(610));
        d.remove_surface(50);
        show_at(&mut d, &l, 620);
        assert_eq!(d.keys(), Some(OLD));
        (d, l)
    };
    let (mut d, l) = in_menu(40);
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 650);
    assert_eq!(exit(&mut d, &l, ms(660), 0), exit_in(SIDE));
    // Only one window, and nothing typed before it.
    let (mut d, l) = in_menu(40);
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 650);
    small(&mut d, &l, 31);
    show_at(&mut d, &l, 660);
    assert_eq!(exit(&mut d, &l, ms(670), 0), []);
    let (mut d, l) = in_menu(40);
    assert_eq!(key(&mut d, &l, ms(630), 0, 8), []);
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 650);
    assert_eq!(xit(&mut d, &l, 660), []);
    // Another key starts nothing, and neither does Enter in a window.
    let (mut d, l) = in_menu(0x51);
    assert_eq!(exit(&mut d, &l, ms(630), 0), []);
    let (mut d, l) = in_menu(0x51);
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 650);
    assert_eq!(exit(&mut d, &l, ms(660), 0), []);
    let (mut d, l) = desk();
    assert_eq!(key(&mut d, &l, ms(0), 0, 40), [(OLD, 40)]);
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 20);
    assert_eq!(exit(&mut d, &l, ms(50), 0), []);
}

/// A button that goes down and up at these times, where the pointer is.
pub(super) fn click(d: &mut Desk, l: &AttachedDesktop, down: u64, up: u64) -> Vec<(u64, Routing)> {
    let mut all = vec![];
    for (time, value) in [(down, 1), (up, 0)] {
        let mut b = batch(1, &[(BUTTON, 1, value)]);
        b.input.events[0].time_ns = ms(time);
        d.clock(ms(time));
        all.extend(d.seat_input(l, &b));
    }
    all
}
/// The menu of the bar is open, and the pointer is on a row of it.
pub(super) fn in_menu() -> (Desk, AttachedDesktop) {
    let (mut d, l) = desk();
    bind_launcher(&mut d);
    publish_bar(&mut d, &l);
    present(&mut d, &l);
    open_menu(&mut d, &l, 0);
    (d, l)
}
pub(super) fn open_menu(d: &mut Desk, l: &AttachedDesktop, at: u64) {
    point(d, 500, l.height - 10);
    click(d, l, at, at + 10);
    child(d, l, 50, BAR, sumi_proto::window::POPUP);
    show_at(d, l, at + 20);
    let layers = d.scene.unwrap().layers;
    let menu = layers.top().unwrap().image.geometry.content;
    point(d, menu.x + 5, menu.y + 5);
}
pub(super) fn menu_goes(d: &mut Desk, l: &AttachedDesktop, at: u64) {
    d.clock(ms(at));
    d.remove_surface(50);
    assert!(d.take_kept(ms(at)).is_none());
    present(d, l);
    assert!(d.take_kept(ms(at)).is_none());
}

/// A click starts a program as well as a key does. The window behind gets nothing of the
/// line, and the new one all of it or nothing.
#[test]
fn a_line_typed_after_a_click_that_starts_is_for_the_new_window_or_for_nobody() {
    // How long the button is down, and when the first key and the window come after it.
    for (held, typed, shown) in [
        (100, 50, 20),
        (100, 50, 100),
        (100, 50, 600),
        (100, 300, 700),
        (100, 300, 4000),
        (900, 100, 700),
        (3000, 100, 700),
        (3000, 499, 1500),
    ] {
        let (mut d, l) = in_menu();
        let up = 1000 + held;
        assert_eq!(click(&mut d, &l, 1000, up).len(), 2);
        menu_goes(&mut d, &l, up + 10);
        small(&mut d, &l, SIDE);
        let mut got = vec![];
        let mut came = false;
        for (i, code) in EXIT.iter().enumerate() {
            let now = typed + 50 * i as u64;
            if now > shown && !std::mem::replace(&mut came, true) {
                show_at(&mut d, &l, up + shown);
            }
            got.extend(key(&mut d, &l, ms(up + now), 0, *code));
        }
        let whole = if shown < typed { exit_in(SIDE) } else { vec![] };
        let what = format!("held {held}, typed {typed}, shown {shown}");
        assert_eq!(got, whole, "{what}");
        assert_eq!(d.take_dropped(u64::MAX), shown > typed, "{what}");
        show_at(&mut d, &l, up + shown.max(1000));
        assert_eq!(key(&mut d, &l, ms(up + 6000), 0, 6), [(SIDE, 6)]);
    }
    // No window comes. Then it is as after a key that starts one.
    let (mut d, l) = in_menu();
    click(&mut d, &l, 1000, 1100);
    menu_goes(&mut d, &l, 1110);
    assert_eq!(key(&mut d, &l, ms(1599), 0, 8), []);
    assert_eq!(exit(&mut d, &l, ms(2099), 0), exit_in(OLD));
    // An app that the tray brings.
    let (mut d, l) = desk();
    publish_strip(&mut d, &l, 13, sumi_proto::window::desktop::TRAY);
    present(&mut d, &l);
    point(&mut d, 500, l.height - 10);
    assert_eq!(click(&mut d, &l, 1000, 1100).len(), 2);
    assert_eq!(exit(&mut d, &l, ms(1300), 0), []);
}

/// A row that asks for something else than a program: a window has the keys then, and has
/// them as soon as it shows. The bar can ask before its menu is gone or after that.
#[test]
fn a_row_of_the_menu_that_starts_nothing_costs_nothing() {
    use sumi_proto::window::{
        MAXIMIZED,
        desktop::{MINIMIZED, SET_STATE},
    };
    let state = |value| Manage {
        operation: SET_STATE,
        value,
        ..activate(OLD)
    };
    let rows = [
        (activate(NEW), NEW),
        (activate(OLD), OLD),
        (state(MINIMIZED), NEW),
        (state(MAXIMIZED), OLD),
    ];
    for (i, (q, to)) in rows.iter().flat_map(|r| [r; 6]).enumerate() {
        let (enter, order) = (i % 2 == 0, i / 2 % 3);
        let (mut d, l) = in_menu();
        if enter {
            assert_eq!(key(&mut d, &l, ms(1100), 0, 40), [(50, 40)]);
        } else {
            click(&mut d, &l, 1000, 1100);
        }
        let ask = |d: &mut Desk| {
            let rights = budget::grants(Component::Panel);
            d.manage_by(BAR, &l, rights, 1, q, Ok(())).unwrap();
        };
        d.clock(ms(1110));
        match order {
            0 => {
                d.remove_surface(50);
                assert!(d.take_kept(ms(1110)).is_none());
                ask(&mut d);
            }
            1 => {
                d.remove_surface(50);
                ask(&mut d);
            }
            _ => {
                ask(&mut d);
                d.remove_surface(50);
            }
        }
        assert!(d.take_kept(ms(1110)).is_none());
        show_at(&mut d, &l, 1120);
        let what = format!("{q:?} enter {enter} order {order}");
        assert_eq!(exit(&mut d, &l, ms(1150), 0), exit_in(*to), "{what}");
        assert!(!d.take_dropped(u64::MAX), "{what}");
        // And the next click there starts something again.
        open_menu(&mut d, &l, 3000);
        click(&mut d, &l, 4000, 4100);
        menu_goes(&mut d, &l, 4110);
        assert_eq!(exit(&mut d, &l, ms(4300), 0), [], "{what}");
    }
    // The menu goes in a turn of its own, and the person types on before the next frame.
    // The window behind was in view all the time.
    let (mut d, l) = in_menu();
    click(&mut d, &l, 1000, 1100);
    d.clock(ms(1110));
    d.remove_surface(50);
    assert!(d.take_kept(ms(1110)).is_none());
    let rights = budget::grants(Component::Panel);
    d.manage_by(BAR, &l, rights, 1, &activate(OLD), Ok(()))
        .unwrap();
    assert!(d.take_kept(ms(1110)).is_none());
    assert_eq!(exit(&mut d, &l, ms(1150), 0), exit_in(OLD));
    // It opens the launcher.
    let (mut d, l) = in_menu();
    click(&mut d, &l, 1000, 1100);
    menu_goes(&mut d, &l, 1110);
    d.request_launcher(ms(1120)).unwrap();
    d.take_launcher_begin();
    map_launcher(&mut d, &l);
    show_at(&mut d, &l, 1140);
    assert_eq!(exit(&mut d, &l, ms(1150), 0)[..4], exit_in(LAUNCHER)[..4]);
    // This row does nothing, and the menu stays.
    let (mut d, l) = in_menu();
    click(&mut d, &l, 1000, 1100);
    d.clock(ms(1000) + LIMIT);
    assert!(d.take_kept(ms(1000) + LIMIT).is_none());
    assert_eq!(key(&mut d, &l, ms(3100), 0, 0x51), [(50, 0x51)]);
}

/// The bar brings nothing after it. Half a second later the keys are for what is in front,
/// as after Enter there, and do not wait for the bar.
#[test]
fn half_a_second_after_a_row_that_brings_nothing_the_keys_are_for_what_is_there() {
    for typed in [1600, 1886, 2500, 2999, 3200] {
        // The menu is still open.
        let (mut d, l) = in_menu();
        click(&mut d, &l, 1000, 1100);
        assert_eq!(key(&mut d, &l, ms(typed), 0, 0x51), [(50, 0x51)], "{typed}");
        // It goes, and it is the second one: the person has closed another before.
        let (mut d, l) = in_menu();
        point(&mut d, 600, 400);
        click(&mut d, &l, 100, 110);
        menu_goes(&mut d, &l, 120);
        open_menu(&mut d, &l, 700);
        click(&mut d, &l, 1000, 1100);
        menu_goes(&mut d, &l, 1110);
        assert_eq!(exit(&mut d, &l, ms(typed), 0), exit_in(OLD), "{typed}");
        assert!(!d.take_dropped(u64::MAX), "{typed}");
    }
}

/// The person has closed one menu of the bar, and now the next one is open. A window that
/// comes over that is not theirs.
#[test]
fn a_window_over_a_new_menu_of_the_bar_does_not_get_its_keys() {
    let again = || {
        let (mut d, l) = in_menu();
        point(&mut d, 600, 400);
        click(&mut d, &l, 1000, 1010);
        menu_goes(&mut d, &l, 1020);
        open_menu(&mut d, &l, 3000);
        small(&mut d, &l, SIDE);
        (d, l)
    };
    // windowd reads the key after the frame, and the person pressed it before that.
    let (mut d, l) = again();
    show_at(&mut d, &l, 4000);
    assert_eq!(key(&mut d, &l, ms(3990), ms(4010), 40), []);
    // And a line that began in the menu.
    let (mut d, l) = again();
    assert_eq!(key(&mut d, &l, ms(3990), 0, 0x51), [(50, 0x51)]);
    show_at(&mut d, &l, 4000);
    assert_eq!(exit(&mut d, &l, ms(4010), 0), []);
}

/// The person closes the menu with it, as with Escape.
#[test]
fn a_click_beside_the_menu_of_the_bar_costs_no_pause() {
    let (mut d, l) = in_menu();
    assert_eq!(key(&mut d, &l, ms(1000), 0, 0x51), [(50, 0x51)]);
    point(&mut d, 600, 400);
    let heard = click(&mut d, &l, 1050, 1090);
    let gone = |a: &Action| matches!(a, Action::Dismiss);
    let mut told = heard.iter().filter(|(id, _)| *id == 50);
    assert!(told.any(|(_, r)| r.actions.iter().any(gone)));
    menu_goes(&mut d, &l, 1100);
    assert_eq!(exit(&mut d, &l, ms(1110), 0), exit_in(OLD));
    assert!(!d.take_dropped(u64::MAX));
    // That was for one menu.
    open_menu(&mut d, &l, 3000);
    click(&mut d, &l, 4000, 4100);
    menu_goes(&mut d, &l, 4110);
    assert_eq!(exit(&mut d, &l, ms(4300), 0), []);
}

/// The bar did nothing, and the window from the click has no picture yet. The keys go on
/// waiting for that, and not longer than for any window.
#[test]
fn the_wait_after_a_click_on_the_bar_has_an_end() {
    let desk = || {
        let (mut d, l) = desk();
        publish_bar(&mut d, &l);
        present(&mut d, &l);
        point(&mut d, 500, l.height - 10);
        (d, l)
    };
    let click = |d: &mut Desk, l: &AttachedDesktop, pressed: u64| {
        let mut b = batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]);
        let events = &mut b.input.events;
        events.iter_mut().for_each(|e| e.time_ns = pressed);
        d.seat_input(l, &b);
    };
    for shown in [true, false] {
        let (mut d, l) = desk();
        tab_at(&mut d, &l, ms(0));
        answer(&mut d, &l, NEW).unwrap();
        d.clock(ms(10));
        click(&mut d, &l, ms(10));
        assert_eq!(exit(&mut d, &l, ms(50), 0), []);
        assert_eq!(d.kept_deadline(), ms(10) + LIMIT);
        d.clock(ms(10) + LIMIT);
        assert!(d.take_kept(ms(10) + LIMIT).is_none());
        assert_eq!(d.kept_deadline(), ms(10) + PICTURE);
        let end = ms(10) + PICTURE - u64::from(shown);
        d.clock(end);
        if shown {
            present(&mut d, &l);
        }
        let got = presses(d.take_kept(end));
        assert_eq!(got, if shown { exit_in(NEW) } else { vec![] });
        assert_eq!(d.kept_deadline(), u64::MAX);
        present(&mut d, &l);
        assert!(d.take_kept(end + PAUSE).is_none());
        assert_eq!(key(&mut d, &l, end + PAUSE, 0, 6), [(NEW, 6)]);
    }
    // windowd was away for longer than both times.
    let (mut d, l) = desk();
    tab_at(&mut d, &l, ms(0));
    answer(&mut d, &l, NEW).unwrap();
    d.clock(ms(10));
    click(&mut d, &l, ms(10));
    assert_eq!(key(&mut d, &l, ms(50), 0, 8), []);
    d.clock(ms(10) + PICTURE);
    assert!(d.take_kept(ms(10) + PICTURE).is_none());
    assert_eq!(d.kept_deadline(), u64::MAX);
    assert!(d.take_dropped(u64::MAX));
    // The window in front came between the click and the turn that reads it. Another one
    // was in view at the click, so it was not that.
    let ((mut d, l), late) = (desk(), ms(1500));
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 1300);
    d.clock(late);
    click(&mut d, &l, ms(1100));
    assert_eq!(key(&mut d, &l, ms(1150), late, 8), []);
    d.clock(ms(1100) + LIMIT);
    assert!(d.take_kept(ms(1100) + LIMIT).is_none());
    assert_eq!(d.kept_deadline(), u64::MAX);
    assert!(d.take_dropped(u64::MAX));
}

/// So is the terminal that Super+Enter opens.
#[test]
fn a_new_terminal_takes_the_keys_from_its_first_frame_on() {
    let (mut d, l) = desk();
    bind_launcher(&mut d);
    assert_eq!(key(&mut d, &l, ms(0), 0, 8), [(OLD, 8)]);
    let enter = [(40, 1, SUPER), (40, 0, SUPER)];
    d.seat_input(&l, &at(1, ms(100), &enter));
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 200);
    assert_eq!(exit(&mut d, &l, ms(210), 0), exit_in(SIDE));
}

/// The person starts something and types on without a break. The new window shows after
/// some keys of the line. It gets the whole line or nothing of it, and the window behind
/// nothing at all, also if windowd reads the keys late.
#[test]
fn a_line_typed_after_a_start_is_for_the_new_window_or_for_nobody() {
    let starts: [fn() -> (Desk, AttachedDesktop); 2] = [
        || {
            let (mut d, l) = desk();
            bind_launcher(&mut d);
            let enter = [(40, 1, SUPER), (40, 0, SUPER)];
            d.seat_input(&l, &at(1, ms(650), &enter));
            (d, l)
        },
        || {
            let (mut d, l) = in_launcher();
            assert_eq!(key(&mut d, &l, ms(650), 0, 40), []);
            withdraw(&mut d);
            assert!(d.take_kept(ms(650)).is_none());
            (d, l)
        },
    ];
    for (start, before, late) in (0..24).map(|i| (starts[i % 2], i / 4, i % 4 > 1)) {
        let (mut d, l) = start();
        small(&mut d, &l, SIDE);
        // So many keys are pressed before the frame.
        let frame = ms(690 + 50 * before as u64);
        let read = if late { ms(1000) } else { 0 };
        let mut got = vec![];
        for (i, code) in EXIT.iter().enumerate() {
            if i == if late { 0 } else { before } {
                d.clock(frame.max(read));
                present(&mut d, &l);
                d.seen_at(frame);
                assert!(d.take_kept(frame.max(read)).is_none());
            }
            got.extend(key(&mut d, &l, ms(700 + 50 * i as u64), read, *code));
        }
        let what = format!("{before} keys before the frame, read late: {late}");
        let whole = if before == 0 { exit_in(SIDE) } else { vec![] };
        assert_eq!(got, whole, "{what}");
        show_at(&mut d, &l, 1500);
        assert_eq!(d.take_dropped(ms(2000)), before > 0, "{what}");
        assert_eq!(key(&mut d, &l, ms(2000), 0, 6), [(SIDE, 6)]);
    }
}

/// A start that fails, or takes long, does not leave the keyboard dead.
#[test]
fn half_a_second_after_a_start_the_keys_are_for_what_is_there() {
    let start = || {
        let (mut d, l) = desk();
        bind_launcher(&mut d);
        let enter = [(40, 1, SUPER), (40, 0, SUPER)];
        d.seat_input(&l, &at(1, ms(100), &enter));
        (d, l)
    };
    let (mut d, l) = start();
    assert_eq!(key(&mut d, &l, ms(599), 0, 8), []);
    assert_eq!(key(&mut d, &l, ms(1098), 0, 8), []);
    assert_eq!(exit(&mut d, &l, ms(1598), 0), exit_in(OLD));
    let (mut d, l) = start();
    assert_eq!(key(&mut d, &l, ms(600), 0, 8), [(OLD, 8)]);
    assert_eq!(d.dropped_deadline(), u64::MAX);
    // It comes after all, in the middle of that line.
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 620);
    assert_eq!(xit(&mut d, &l, 650), []);
    // A window of the program that has the keys already is what was started, too.
    let (mut d, l) = start();
    dialog(&mut d, &l, 50, OLD);
    show_at(&mut d, &l, 200);
    assert_eq!(exit(&mut d, &l, ms(210), 0), exit_in(50));
    // But nobody saw this one.
    let (mut d, l) = start();
    dialog(&mut d, &l, 50, OLD);
    assert!(d.take_kept(ms(150)).is_none());
    d.remove_surface(50);
    show_at(&mut d, &l, 200);
    assert_eq!(exit(&mut d, &l, ms(210), 0), []);
    // On an empty desktop.
    let (mut d, l) = start();
    d.remove_surface(OLD);
    d.remove_surface(NEW);
    show_at(&mut d, &l, 150);
    assert_eq!(d.keys(), None);
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 200);
    assert_eq!(exit(&mut d, &l, ms(210), 0), exit_in(SIDE));
}

/// It says where the keys go, so the start does not matter any more.
#[test]
fn a_choice_after_a_start_has_its_keys() {
    let start = || {
        let (mut d, l) = desk();
        bind_launcher(&mut d);
        d.seat_input(&l, &at(1, ms(0), &[(8, 1, 0)]));
        let enter = [(40, 1, SUPER), (40, 0, SUPER)];
        d.seat_input(&l, &at(1, ms(100), &enter));
        // A key that is down since before is no part of a line.
        assert_eq!(keys_of(d.seat_input(&l, &at(1, ms(110), &[(8, 2, 0)]))), []);
        assert_eq!(d.dropped_deadline(), u64::MAX);
        (d, l)
    };
    let (mut d, l) = start();
    tab_at(&mut d, &l, ms(120));
    answer(&mut d, &l, NEW).unwrap();
    show_at(&mut d, &l, 130);
    assert_eq!(exit(&mut d, &l, ms(150), 0), exit_in(NEW));
    let (mut d, l) = start();
    tab_at(&mut d, &l, ms(120));
    assert_eq!(exit(&mut d, &l, ms(150), 0), []);
    answer(&mut d, &l, NEW).unwrap();
    present(&mut d, &l);
    assert_eq!(presses(d.take_kept(ms(400))), exit_in(NEW));
    let (mut d, l) = start();
    point(&mut d, 100, 100);
    d.seat_input(&l, &batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]));
    assert_eq!(exit(&mut d, &l, ms(150), 0), exit_in(OLD));
    let (mut d, l) = start();
    d.seat_input(&l, &at(1, ms(120), &[(0x1f, 1, SUPER), (0x1f, 0, SUPER)]));
    d.seat_input(&l, &at(1, ms(130), &[(0x1e, 1, SUPER), (0x1e, 0, SUPER)]));
    show_at(&mut d, &l, 140);
    assert_eq!(exit(&mut d, &l, ms(150), 0), exit_in(OLD));
}

/// The person closes the menu of the bar, and does not have to wait for anything.
#[test]
fn escape_in_the_menu_of_the_bar_costs_no_pause() {
    const ESC: u16 = 0x29;
    let menu = |keys: &[u16]| {
        let (mut d, l) = desk();
        publish_bar(&mut d, &l);
        present(&mut d, &l);
        point(&mut d, 500, l.height - 10);
        d.seat_input(&l, &batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]));
        child(&mut d, &l, 50, BAR, sumi_proto::window::POPUP);
        show_at(&mut d, &l, 20);
        for (i, code) in keys.iter().enumerate() {
            let got = key(&mut d, &l, ms(600 + 10 * i as u64), 0, *code);
            // For Escape the menu hears that it has to go. After that it gets no key.
            assert_eq!(got.len(), usize::from(!keys[..=i].contains(&ESC)));
        }
        d.clock(ms(640));
        d.remove_surface(50);
        show_at(&mut d, &l, 640);
        exit(&mut d, &l, ms(650), 0)
    };
    assert_eq!(menu(&[ESC]), exit_in(OLD));
    assert_eq!(menu(&[0x51, 40, ESC]), exit_in(OLD));
    // It went by itself in the middle of what the person typed.
    assert_eq!(menu(&[ESC, 0x51]), []);
    assert_eq!(menu(&[40, 0x51]), []);
}

/// Whatever goes or comes by itself, once windowd has nothing more to draw, the window
/// in front takes keys after a pause.
#[test]
fn no_change_of_windows_leaves_the_keyboard_dead() {
    let twin = |d: &mut Desk, l: &AttachedDesktop| {
        let (x, y, w, h) = (40, 40, 800, 600);
        publish(d, l, SIDE, Rect { x, y, w, h });
    };
    for how in 0..8 {
        let (mut d, l) = desk();
        bind_launcher(&mut d);
        assert_eq!(key(&mut d, &l, ms(0), 0, 8), [(OLD, 8)]);
        let mut to = OLD;
        match how {
            // One comes, and one goes, at the very same place.
            0 => {
                twin(&mut d, &l);
                to = SIDE;
            }
            1 => {
                twin(&mut d, &l);
                show_at(&mut d, &l, 20);
                d.remove_surface(SIDE);
            }
            // Nobody has seen it.
            2 => {
                twin(&mut d, &l);
                assert!(d.take_kept(ms(20)).is_none());
                d.remove_surface(SIDE);
            }
            // It goes while its frame is on its way.
            3 | 4 => {
                twin(&mut d, &l);
                let mut pixels = vec![0; (l.stride * l.height) as usize];
                let frame = d.paint(&l, &mut pixels).unwrap().unwrap();
                d.remove_surface(SIDE);
                if how == 4 {
                    assert!(d.take_kept(ms(20)).is_none());
                }
                ack(&mut d, frame, true);
            }
            5 => {
                dialog(&mut d, &l, 50, OLD);
                show_at(&mut d, &l, 20);
                d.remove_surface(50);
            }
            6 => {
                dialog(&mut d, &l, 50, OLD);
                show_at(&mut d, &l, 20);
                d.remove_surface(50);
                d.remove_surface(OLD);
                to = NEW;
            }
            _ => {
                d.seat_input(&l, &at(1, ms(10), &[(SPACE, 1, SUPER), (SPACE, 0, SUPER)]));
                show_launcher(&mut d, &l);
                d.remove_surface(LAUNCHER);
            }
        }
        assert!(d.take_kept(ms(30)).is_none());
        for _ in 0..10 {
            if d.changed(&l) {
                present(&mut d, &l);
            }
        }
        assert!(!d.changed(&l), "{how}");
        assert!(d.take_kept(ms(40)).is_none());
        assert_eq!(key(&mut d, &l, ms(700), 0, 6), [(to, 6)], "{how}");
    }
}

/// A key that hangs is held by nobody after ten seconds. Shift is another
/// matter: with it a letter would mean something else.
#[test]
fn a_letter_that_hangs_does_not_silence_the_windows() {
    for (code, after, counts) in [
        (4, 9_999, false),
        (4, 10_000, true),
        (0xe1, 10_000, false),
        (0xe1, 99_000, false),
    ] {
        let (mut d, l) = desk();
        d.seat_input(&l, &at(1, ms(0), &[(code, 1, 0)]));
        d.remove_surface(OLD);
        present(&mut d, &l);
        let got = key(&mut d, &l, ms(after), 0, 6);
        assert_eq!(got.len(), usize::from(counts), "{code} {after}");
    }
}
/// The end of a held Backspace is missing, so Return would run the wrong line.
#[test]
fn lost_repeats_begin_a_pause() {
    let (mut d, l) = desk();
    choose(&mut d, &l);
    answer(&mut d, &l, NEW).unwrap();
    d.seat_input(&l, &at(1, ms(0), &[(0x2a, 1, 0)]));
    for i in 1..70 {
        d.seat_input(&l, &at(1, ms(10 * i), &[(0x2a, 2, 0)]));
    }
    d.seat_input(&l, &at(1, ms(700), &[(0x2a, 0, 0)]));
    present(&mut d, &l);
    assert_eq!(key(&mut d, &l, ms(800), 0, 40), []);
    assert!(d.take_dropped(ms(1300)));
    assert_eq!(key(&mut d, &l, ms(1300), 0, 6), [(NEW, 6)]);
}

/// Super+Shift+2 sends the window to another desktop, and Super+2 goes after it. The frame
/// of the desktop without it is still on its way then, and hides it for a moment.
#[test]
fn a_frame_from_before_a_choice_does_not_cost_its_keys() {
    use sumi_proto::screen::mods::SHIFT;
    // How many keys are pressed before that frame comes, and whether a key is down.
    for (before, held) in (0..=EXIT.len()).flat_map(|n| [(n, false), (n, true)]) {
        let (mut d, l) = desk();
        d.clock(ms(0));
        d.remove_surface(NEW);
        present(&mut d, &l);
        d.take_kept(ms(0));
        if held {
            d.seat_input(&l, &at(1, ms(10), &[(6, 1, 0)]));
        }
        let two = [(0x1f, 1, SUPER | SHIFT), (0x1f, 0, SUPER)];
        d.seat_input(&l, &at(1, ms(50), &two));
        assert_eq!(d.keys(), None);
        let mut pixels = vec![0; (l.stride * l.height) as usize];
        let empty = d.paint(&l, &mut pixels).unwrap().unwrap();
        d.seat_input(&l, &at(1, ms(90), &[(0x1f, 1, SUPER), (0x1f, 0, SUPER)]));
        assert_eq!(d.keys(), Some(OLD));
        if held {
            d.seat_input(&l, &at(1, ms(95), &[(6, 0, 0)]));
        }
        let mut got = vec![];
        let mut empty = Some(empty);
        for (i, code) in EXIT.iter().enumerate() {
            let now = ms(100 + 50 * i as u64);
            if i == before {
                ack(&mut d, empty.take().unwrap(), true);
                got.extend(presses(d.take_kept(now)));
            }
            got.extend(key(&mut d, &l, now, 0, *code));
        }
        if let Some(empty) = empty {
            ack(&mut d, empty, true);
        }
        assert!(!d.presented.unwrap().layers.visible(OLD));
        assert!(d.take_kept(ms(400)).is_none());
        d.clock(ms(400));
        present(&mut d, &l);
        got.extend(presses(d.take_kept(ms(400))));
        assert_eq!(got, exit_in(OLD), "{before} keys, one down: {held}");
        assert!(!d.take_dropped(u64::MAX));
        assert_eq!(key(&mut d, &l, ms(420), 0, 6), [(OLD, 6)]);
    }
}

/// An application is not told that it is inactive while only its own next window waits for
/// its first frame. The same while a window of another program waits that opened by itself:
/// that one does not have the keys yet.
#[test]
fn an_application_stays_active_while_its_own_next_window_is_awaited() {
    let (mut d, l) = desk();
    assert_eq!(d.key_in_family(OLD, 0, 0), OLD);
    dialog(&mut d, &l, 50, OLD);
    // The old window has no keys now, and the new one not yet.
    assert!(!d.focused(OLD) && !d.focused(50));
    assert_eq!(d.key_in_family(OLD, 50, OLD), OLD);
    // It was not active before, or its other window has gone or is on no desktop.
    assert_eq!(d.key_in_family(OLD, 50, 0), 0);
    assert_eq!(d.key_in_family(OLD, 50, 77), 0);
    assert_eq!(d.key_in_family(77, 50, 77), 0);
    assert!(d.on_desktop(NEW));
    assert_eq!(d.key_in_family(OLD, 50, NEW), 0);
    // No other application is active meanwhile.
    assert_eq!(d.key_in_family(NEW, 0, NEW), 0);
    show_at(&mut d, &l, 20);
    assert_eq!(d.key_in_family(OLD, 50, OLD), 50);
    d.remove_surface(50);
    assert_eq!(d.key_in_family(OLD, 0, 50), OLD);
    small(&mut d, &l, SIDE);
    assert_eq!(d.key_in_family(OLD, 0, OLD), OLD);
    assert_eq!(d.key_in_family(SIDE, 0, 0), 0);
    show_at(&mut d, &l, 40);
    assert_eq!(d.key_in_family(OLD, 0, OLD), 0);
    assert_eq!(d.key_in_family(SIDE, 0, 0), SIDE);
}

/// The log of a test desktop has a reason for each key that did not wait, and none else.
#[cfg(feature = "desktop-tests")]
#[test]
fn a_key_that_did_not_wait_has_a_reason() {
    let (mut d, l) = desk();
    assert_eq!(key(&mut d, &l, ms(0), 0, 8), [(OLD, 8)]);
    assert!(d.take_why().is_none());
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 20);
    assert_eq!(key(&mut d, &l, ms(50), 0, 6), []);
    assert_eq!(d.take_why(), Some("in a pause or after a wait"));
    assert!(d.take_why().is_none());
    // These wait.
    choose(&mut d, &l);
    assert_eq!(exit(&mut d, &l, ms(700), 0), []);
    assert!(d.take_why().is_none());
}

/// What the person does right after the window in front has gone by itself.
#[derive(Clone, Copy, Debug)]
enum Chooses {
    Switcher,
    Bar,
    Desktop,
    SuperSpace,
    SuperEnter,
}
const CHOICES: [Chooses; 5] = [
    Chooses::Switcher,
    Chooses::Bar,
    Chooses::Desktop,
    Chooses::SuperSpace,
    Chooses::SuperEnter,
];
/// Somebody types in a window. `held` is a key that stays down there. At 1010 ms the
/// window goes, and OLD is in front.
fn window_went(held: bool) -> (Desk, AttachedDesktop) {
    let (mut d, l) = desk();
    bind_launcher(&mut d);
    publish_bar(&mut d, &l);
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 0);
    assert_eq!(key(&mut d, &l, ms(1000), 0, 8), [(SIDE, 8)]);
    if held {
        let down = d.seat_input(&l, &at(1, ms(1005), &[(4, 1, 0)]));
        assert_eq!(presses(down), [(SIDE, 4)]);
    }
    d.clock(ms(1010));
    d.remove_surface(SIDE);
    show_at(&mut d, &l, 1010);
    assert_eq!(d.keys(), Some(OLD));
    (d, l)
}
/// The choice at `now`, and what it brings. The answer is the window that shows then.
fn chooses(d: &mut Desk, l: &AttachedDesktop, how: Chooses, now: u64) -> u64 {
    d.clock(ms(now));
    let press = |code: u16| at(1, ms(now), &[(code, 1, SUPER), (code, 0, SUPER)]);
    let to = match how {
        Chooses::Switcher => {
            tab_at(d, l, ms(now));
            answer(d, l, NEW).unwrap();
            NEW
        }
        Chooses::Bar => {
            point(d, 500, l.height - 10);
            click(d, l, now, now);
            let rights = budget::grants(Component::Panel);
            d.manage_by(BAR, l, rights, 1, &activate(NEW), Ok(()))
                .unwrap();
            NEW
        }
        Chooses::Desktop => {
            d.seat_input(l, &press(0x20));
            d.seat_input(l, &press(0x1e));
            OLD
        }
        Chooses::SuperSpace => {
            d.seat_input(l, &press(SPACE));
            map_launcher(d, l);
            LAUNCHER
        }
        Chooses::SuperEnter => {
            d.seat_input(l, &press(40));
            small(d, l, 31);
            31
        }
    };
    present(d, l);
    assert!(d.take_kept(ms(now)).is_none());
    assert_eq!(d.keys(), Some(to), "{how:?}");
    to
}
/// The letters of `exit`. The launcher keeps Return for itself.
fn letters(d: &mut Desk, l: &AttachedDesktop, from: u64) -> Vec<(u64, u16)> {
    let four = EXIT[..4].iter().enumerate();
    four.flat_map(|(i, &code)| key(d, l, ms(from + 50 * i as u64), 0, code))
        .collect()
}

/// The pause is there for a line that was meant for the window before. After a choice the
/// person types for what they chose.
#[test]
fn a_choice_ends_a_pause_in_which_no_key_was_lost() {
    for how in CHOICES {
        for gap in [20, 100, 250, 450] {
            let what = format!("{how:?} after {gap}");
            let (mut d, l) = window_went(false);
            let to = chooses(&mut d, &l, how, 1000 + gap);
            let got = letters(&mut d, &l, 1005 + gap);
            assert_eq!(got, exit_in(to)[..4], "{what}");
            assert!(!d.take_dropped(u64::MAX), "{what}");
            // With a letter that nobody got, it is a line with a hole.
            let (mut d, l) = window_went(false);
            assert_eq!(key(&mut d, &l, ms(1015), 0, 5), []);
            let to = chooses(&mut d, &l, how, 1015 + gap);
            assert_eq!(letters(&mut d, &l, 1020 + gap), [], "{what}");
            assert_eq!(key(&mut d, &l, ms(3000), 0, 6), [(to, 6)], "{what}");
        }
    }
}

/// A key from before the choice is never for the window that was chosen: one that is read
/// after it, as those of a mouse and a keyboard can be, and one that is still down.
#[test]
fn a_key_from_before_the_choice_does_not_reach_what_was_chosen() {
    for how in CHOICES {
        let (mut d, l) = window_went(false);
        chooses(&mut d, &l, how, 1100);
        assert_eq!(key(&mut d, &l, ms(1099), ms(1105), 5), [], "{how:?}");
        assert_eq!(letters(&mut d, &l, 1110), [], "{how:?}");

        let (mut d, l) = window_went(true);
        chooses(&mut d, &l, how, 1100);
        let mut got = d.seat_input(&l, &at(1, ms(1110), &[(4, 2, 0), (4, 0, 0)]));
        got.extend(d.take_kept(ms(1110)));
        assert_eq!(keys_of(got), [], "{how:?}");
    }
}

/// Only the person chooses.
#[test]
fn what_a_program_brings_does_not_end_the_pause() {
    let (mut d, l) = window_went(false);
    let rights = budget::grants(Component::Panel);
    d.manage_by(BAR, &l, rights, 1, &activate(NEW), Ok(()))
        .unwrap();
    show_at(&mut d, &l, 1020);
    assert_eq!(d.keys(), Some(NEW));
    assert_eq!(exit(&mut d, &l, ms(1030), 0), []);
    let (mut d, l) = window_went(false);
    d.request_launcher(ms(1020)).unwrap();
    d.take_launcher_begin();
    map_launcher(&mut d, &l);
    show_at(&mut d, &l, 1025);
    assert_eq!(d.keys(), Some(LAUNCHER));
    assert_eq!(letters(&mut d, &l, 1030), []);
}
