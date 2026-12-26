//! What windowd claims about the screen, and until when.
use super::{
    owner::{
        child, click, dialog, in_launcher, in_menu, menu_goes, ms, open_menu, show_at, withdraw,
        xit,
    },
    *,
};

/// It opens, is painted and goes again before the display shows that frame. The person sees it
/// and types for it.
#[test]
fn a_window_that_went_before_its_frame_leaves_no_keys_behind_it() {
    for times in [1, 100] {
        let (mut d, l) = desk();
        let mut pixels = vec![0; (l.stride * l.height) as usize];
        assert_eq!(key(&mut d, &l, ms(0), 0, 8), [(OLD, 8)]);
        for n in 0..times {
            let t = 1000 + 1000 * n;
            d.clock(ms(t));
            small(&mut d, &l, SIDE);
            let frame = d.paint(&l, &mut pixels).unwrap().unwrap();
            d.remove_surface(SIDE);
            d.clock(ms(t + 10));
            ack(&mut d, frame, true);
            d.seen_at(ms(t + 10));
            assert_eq!(exit(&mut d, &l, ms(t + 20), 0), [], "{n}");
            show_at(&mut d, &l, t + 300);
            // The rest of a line does not go on in the window behind.
            assert_eq!(key(&mut d, &l, ms(t + 310), 0, 40), [], "{n}");
            assert_eq!(key(&mut d, &l, ms(t + 850), 0, 6), [(OLD, 6)], "{n}");
        }
    }
}

/// The same with a second window of the program that has the keys. It reads the line anyway.
#[test]
fn a_window_of_the_same_program_that_went_before_its_frame_costs_nothing() {
    let (mut d, l) = desk();
    let mut pixels = vec![0; (l.stride * l.height) as usize];
    let owner = crate::observe::Owner {
        app: 1,
        pid: 53,
        uid: 1000,
    };
    d.owners.insert(OLD, owner);
    d.owners.insert(SIDE, owner);
    settle(&mut d);
    assert_eq!(key(&mut d, &l, ms(1000), 0, 8), [(OLD, 8)]);
    small(&mut d, &l, SIDE);
    let frame = d.paint(&l, &mut pixels).unwrap().unwrap();
    d.remove_surface(SIDE);
    d.owners.remove(&SIDE);
    ack(&mut d, frame, true);
    d.seen_at(ms(1010));
    assert_eq!(xit(&mut d, &l, 1020).len(), 4);
}

/// The menu acts when the button is up, so it starts the program then. A modifier says nothing
/// about that, also if the button is down for long after it.
#[test]
fn shift_during_a_click_on_a_row_does_not_undo_the_start() {
    const SHIFT: u16 = 0xe1;
    let button = |d: &mut Desk, l: &AttachedDesktop, t, value| {
        let mut b = batch(1, &[(BUTTON, 1, value)]);
        b.input.events[0].time_ns = ms(t);
        d.clock(ms(t));
        d.seat_input(l, &b);
    };
    for shift in [1050, 1720] {
        let (mut d, l) = in_menu();
        let hold = |d: &mut Desk, now: bool| {
            if now {
                d.seat_input(&l, &at(1, ms(shift), &[(SHIFT, 1, 0), (SHIFT, 0, 0)]));
            }
        };
        button(&mut d, &l, 1000, 1);
        hold(&mut d, shift < 1700);
        button(&mut d, &l, 1700, 0);
        hold(&mut d, shift > 1700);
        menu_goes(&mut d, &l, 1730);
        assert_eq!(key(&mut d, &l, ms(1750), 0, 8), [], "{shift}");
        small(&mut d, &l, SIDE);
        show_at(&mut d, &l, 1770);
        assert_eq!(xit(&mut d, &l, 1800), [], "{shift}");
        assert_eq!(key(&mut d, &l, ms(2600), 0, 6), [(SIDE, 6)], "{shift}");
    }
}

/// windowd reads the key after the click, but the person typed it before.
#[test]
fn a_key_from_before_a_click_is_not_for_the_clicked_window() {
    let (mut d, l) = desk();
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 20);
    assert_eq!(key(&mut d, &l, ms(1000), 0, 8), [(SIDE, 8)]);
    point(&mut d, 100, 100);
    click(&mut d, &l, 1100, 1110);
    assert!(d.focused(OLD));
    assert_eq!(key(&mut d, &l, ms(1090), ms(1120), 27), []);
    assert_eq!(key(&mut d, &l, ms(1150), 0, 40), []);
    assert_eq!(key(&mut d, &l, ms(1700), 0, 6), [(OLD, 6)]);
}

/// Escape closes the menu, and that takes a moment. What is typed meanwhile is for no window,
/// and the rest of the line is not run in the one behind.
#[test]
fn a_key_after_escape_in_the_menu_of_the_bar_is_not_for_the_menu() {
    let (mut d, l) = in_menu();
    assert_eq!(key(&mut d, &l, ms(1000), 0, 0x29), []);
    assert_eq!(key(&mut d, &l, ms(1010), 0, 8), []);
    menu_goes(&mut d, &l, 1020);
    assert_eq!(xit(&mut d, &l, 1030), []);
    assert_eq!(key(&mut d, &l, ms(1700), 0, 6), [(OLD, 6)]);
    // Who types on after the menu has gone notices nothing.
    open_menu(&mut d, &l, 3000);
    assert_eq!(key(&mut d, &l, ms(4000), 0, 0x29), []);
    menu_goes(&mut d, &l, 4010);
    assert_eq!(exit(&mut d, &l, ms(4020), 0), exit_in(OLD));
    // A click beside the menu closes it as well.
    open_menu(&mut d, &l, 6000);
    point(&mut d, 600, 400);
    click(&mut d, &l, 7000, 7010);
    assert_eq!(key(&mut d, &l, ms(7020), 0, 8), []);
}

/// Its program hangs, so the menu does not go. Then it is a window like any other again.
#[test]
fn a_closed_menu_that_stays_does_not_silence_the_keyboard() {
    let (mut d, l) = in_menu();
    assert_eq!(key(&mut d, &l, ms(1000), 0, 0x29), []);
    assert_eq!(key(&mut d, &l, ms(2900), 0, 8), []);
    assert_eq!(key(&mut d, &l, ms(3500), 0, 6), [(50, 6)]);
    // So the line in it does not go on behind it.
    menu_goes(&mut d, &l, 3510);
    assert_eq!(xit(&mut d, &l, 3520), []);
    // The same if the person pressed Escape before the menu showed. The bar does not hear that.
    let (mut d, l) = desk();
    bind_launcher(&mut d);
    publish_bar(&mut d, &l);
    settle(&mut d);
    point(&mut d, 500, l.height - 10);
    click(&mut d, &l, 1000, 1010);
    child(&mut d, &l, 50, BAR, sumi_proto::window::POPUP);
    assert_eq!(key(&mut d, &l, ms(1020), 0, 0x29), []);
    show_at(&mut d, &l, 1030);
    assert_eq!(key(&mut d, &l, ms(3500), 0, 8), [(50, 8)]);
    menu_goes(&mut d, &l, 3510);
    assert_eq!(xit(&mut d, &l, 3520), []);
}

/// The key went to the menu, and then windowd reads the click on a row from before it. The line
/// has begun in the menu, so its end is not for what the row starts.
#[test]
fn a_start_that_is_read_late_does_not_get_the_end_of_a_line() {
    let (mut d, l) = in_menu();
    let button = |d: &mut Desk, t, value| {
        let mut b = batch(1, &[(BUTTON, 1, value)]);
        b.input.events[0].time_ns = ms(t);
        d.seat_input(&l, &b);
    };
    button(&mut d, 1000, 1);
    assert_eq!(key(&mut d, &l, ms(1060), 0, 8), [(50, 8)]);
    button(&mut d, 1050, 0);
    menu_goes(&mut d, &l, 1070);
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 1080);
    assert_eq!(xit(&mut d, &l, 1100), []);
    assert_eq!(key(&mut d, &l, ms(1900), 0, 6), [(SIDE, 6)]);
}

/// The person types, and a window comes by itself. A click on it does not say that the rest
/// of the line is for that.
#[test]
fn a_click_on_a_window_that_came_by_itself_does_not_end_the_pause() {
    let (mut d, l) = desk();
    assert_eq!(key(&mut d, &l, ms(1000), 0, 8), [(OLD, 8)]);
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 1020);
    let place = d
        .scene
        .unwrap()
        .layers
        .top()
        .unwrap()
        .image
        .geometry
        .content;
    point(&mut d, place.x + 5, place.y + 5);
    click(&mut d, &l, 1050, 1060);
    assert!(d.focused(SIDE));
    assert_eq!(xit(&mut d, &l, 1100), []);
    assert_eq!(key(&mut d, &l, ms(1800), 0, 6), [(SIDE, 6)]);
}

/// windowd is behind and hears first of the start, and then of the frame that shows another
/// new window. That was on the screen before the start, so it is not what was started.
#[test]
fn a_window_that_was_there_at_the_start_is_not_what_was_started() {
    let (mut d, l) = desk();
    bind_launcher(&mut d);
    let mut pixels = vec![0; (l.stride * l.height) as usize];
    small(&mut d, &l, SIDE);
    let frame = d.paint(&l, &mut pixels).unwrap().unwrap();
    d.clock(ms(1040));
    let enter = [(40, 1, SUPER), (40, 0, SUPER)];
    d.seat_input(&l, &at(1, ms(1030), &enter));
    ack(&mut d, frame, true);
    d.seen_at(ms(1020));
    assert!(d.focused(SIDE));
    assert_eq!(exit(&mut d, &l, ms(1050), 0), []);
}

/// The bar brings the window forward that is in front already, and the person starts something.
/// Then the display refuses a frame. So that window is no news, and gets nothing of the line.
#[test]
fn a_refused_frame_makes_no_old_window_new() {
    let (mut d, l) = desk();
    bind_launcher(&mut d);
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 1000);
    d.seen_at(ms(1000));
    let rights = budget::grants(Component::Panel);
    d.manage_by(BAR, &l, rights, 1, &activate(SIDE), Ok(()))
        .unwrap();
    let enter = [(40, 1, SUPER), (40, 0, SUPER)];
    d.seat_input(&l, &at(1, ms(1900), &enter));
    d.seen_at(ms(1910));
    assert_eq!(exit(&mut d, &l, ms(1920), 0), []);
}

/// The person goes on in the menu, and then what they chose there brings a window. The line
/// began in the menu, so its end is not for that.
#[test]
fn a_line_that_began_in_the_menu_does_not_end_in_what_its_row_brings() {
    let (mut d, l) = in_menu();
    assert_eq!(key(&mut d, &l, ms(1000), 0, 40), [(50, 40)]);
    assert_eq!(key(&mut d, &l, ms(1010), 0, 8), [(50, 8)]);
    let rights = budget::grants(Component::Panel);
    d.manage_by(BAR, &l, rights, 1, &activate(NEW), Ok(()))
        .unwrap();
    // It does not wait for the picture either.
    assert_eq!(key(&mut d, &l, ms(1015), 0, 8), []);
    menu_goes(&mut d, &l, 1020);
    show_at(&mut d, &l, 1030);
    assert!(d.focused(NEW));
    assert_eq!(xit(&mut d, &l, 1040), []);
    assert_eq!(key(&mut d, &l, ms(1800), 0, 6), [(NEW, 6)]);
}

/// The window in front goes, and then the launcher that the person had closed before a frame showed
/// it. What is behind both has the keys, but the screen has not shown that.
#[test]
fn a_launcher_that_was_closed_unseen_hands_no_keys_on() {
    let (mut d, l) = desk();
    bind_launcher(&mut d);
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 0);
    d.clock(ms(1000));
    let keys = [
        (SPACE, 1, SUPER),
        (SPACE, 0, SUPER),
        (0x29, 1, 0),
        (0x29, 0, 0),
    ];
    d.seat_input(&l, &at(1, ms(1000), &keys));
    map_launcher(&mut d, &l);
    assert!(d.take_kept(ms(1000)).is_none());
    for id in [SIDE, LAUNCHER] {
        d.remove_surface(id);
        assert!(d.take_kept(ms(1000)).is_none());
    }
    assert_eq!(d.keys(), Some(OLD));
    assert_eq!(xit(&mut d, &l, 1010), []);
}

/// A program that runs already can answer a start with a window that it has. It is what was
/// started if no frame had shown it in front before.
#[test]
fn a_start_can_bring_a_window_that_was_there() {
    let brings = |d: &mut Desk, l: &AttachedDesktop| {
        let rights = budget::grants(Component::Panel);
        d.manage_by(77, l, rights, 1, &activate(SIDE), Ok(()))
            .unwrap();
    };
    let enter = [(40, 1, SUPER), (40, 0, SUPER)];
    // Before the start it can have come after the last frame was painted.
    for before in [false, true] {
        let (mut d, l) = desk();
        bind_launcher(&mut d);
        small(&mut d, &l, SIDE);
        show_at(&mut d, &l, 0);
        point(&mut d, 100, 100);
        click(&mut d, &l, 500, 510);
        let mut pixels = vec![0; (l.stride * l.height) as usize];
        let frame = d.paint(&l, &mut pixels).unwrap().unwrap();
        if before {
            brings(&mut d, &l);
        }
        d.clock(ms(1000));
        ack(&mut d, frame, true);
        d.seen_at(ms(1000));
        d.seat_input(&l, &at(1, ms(1010), &enter));
        if !before {
            brings(&mut d, &l);
        }
        show_at(&mut d, &l, 1020);
        d.seen_at(ms(1020));
        assert!(d.focused(SIDE));
        assert_eq!(exit(&mut d, &l, ms(1030), 0), exit_in(SIDE), "{before}");
    }
}

/// The window in front opens a dialog. That ends no wait for the bar.
#[test]
fn a_dialog_does_not_end_the_wait_for_the_bar() {
    let (mut d, l) = desk();
    publish_bar(&mut d, &l);
    settle(&mut d);
    point(&mut d, 500, l.height - 10);
    click(&mut d, &l, 1000, 1000);
    assert_eq!(key(&mut d, &l, ms(1010), 0, 8), []);
    dialog(&mut d, &l, 50, OLD);
    assert!(d.take_kept(ms(1020)).is_none());
    assert_eq!(d.keys(), Some(50));
    let rights = budget::grants(Component::Panel);
    d.manage_by(BAR, &l, rights, 1, &activate(NEW), Ok(()))
        .unwrap();
    let mut got = xit(&mut d, &l, 1030);
    d.clock(ms(1300));
    present(&mut d, &l);
    got.extend(presses(d.take_kept(ms(1300))));
    assert_eq!(got, exit_in(NEW));
}

/// The letters waited for the switcher's window and are there. Then windowd reads a click from
/// before them, so the line has begun in that window.
#[test]
fn a_click_from_before_letters_that_waited_does_not_get_the_end_of_their_line() {
    let (mut d, l) = desk();
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 0);
    tab_at(&mut d, &l, ms(1000));
    assert_eq!(key(&mut d, &l, ms(1060), 0, 8), []);
    answer(&mut d, &l, OLD).unwrap();
    d.clock(ms(1070));
    present(&mut d, &l);
    assert_eq!(presses(d.take_kept(ms(1070))), [(OLD, 8)]);
    let place = d.scene.as_ref().unwrap().layers.iter();
    let place = place.map(|l| l.image).find(|i| i.surface == SIDE).unwrap();
    let place = place.geometry.content;
    point(&mut d, place.x + 5, place.y + 5);
    click(&mut d, &l, 1050, 1055);
    assert!(d.focused(SIDE) || d.keys() == Some(SIDE));
    show_at(&mut d, &l, 1090);
    assert_eq!(xit(&mut d, &l, 1100), []);
    assert_eq!(key(&mut d, &l, ms(1900), 0, 6), [(SIDE, 6)]);
}

/// The person closes the menu, or takes its row that closes the window behind it. That window goes
/// before the menu does. The next one was not what they saw behind the menu.
#[test]
fn a_window_that_goes_before_the_closed_menu_hands_no_keys_on() {
    for row in [false, true] {
        let (mut d, l) = desk();
        bind_launcher(&mut d);
        publish_bar(&mut d, &l);
        small(&mut d, &l, SIDE);
        settle(&mut d);
        open_menu(&mut d, &l, 0);
        if row {
            assert_eq!(key(&mut d, &l, ms(1000), 0, 40), [(50, 40)]);
            let close = Manage {
                operation: sumi_proto::window::desktop::CLOSE,
                ..activate(SIDE)
            };
            let rights = budget::grants(Component::Panel);
            d.manage_by(BAR, &l, rights, 1, &close, Ok(())).unwrap();
        } else {
            assert_eq!(key(&mut d, &l, ms(1000), 0, 0x29), []);
        }
        for id in [SIDE, 50] {
            d.clock(ms(1010));
            d.remove_surface(id);
            assert!(d.take_kept(ms(1010)).is_none());
        }
        assert_eq!(d.keys(), Some(OLD));
        assert_eq!(xit(&mut d, &l, 1020), [], "{row}");
        show_at(&mut d, &l, 1300);
        assert_eq!(key(&mut d, &l, ms(1900), 0, 6), [(OLD, 6)], "{row}");
    }
}

/// Return in the menu, and then a frame shows another window in front, which goes at once. The
/// person has not seen the menu in front since, so it gets nothing.
#[test]
fn a_menu_below_a_window_gets_no_key_after_return() {
    let (mut d, l) = in_menu();
    let mut pixels = vec![0; (l.stride * l.height) as usize];
    small(&mut d, &l, SIDE);
    let frame = d.paint(&l, &mut pixels).unwrap().unwrap();
    assert_eq!(key(&mut d, &l, ms(1000), 0, 40), [(50, 40)]);
    d.clock(ms(1010));
    ack(&mut d, frame, true);
    d.seen_at(ms(1010));
    d.remove_surface(SIDE);
    assert_eq!(d.keys(), Some(50));
    assert_eq!(key(&mut d, &l, ms(1020), 0, 8), []);
}

/// The person clicks beside the menu or the launcher and types. windowd reads the first letter
/// before the click, so the line has begun in what the click closes.
#[test]
fn a_click_that_closes_and_is_read_late_leaves_no_end_of_a_line() {
    let (mut d, l) = in_menu();
    assert_eq!(key(&mut d, &l, ms(1060), 0, 8), [(50, 8)]);
    point(&mut d, 600, 400);
    click(&mut d, &l, 1050, 1055);
    menu_goes(&mut d, &l, 1070);
    assert_eq!(xit(&mut d, &l, 1100), []);
    assert_eq!(key(&mut d, &l, ms(1900), 0, 6), [(OLD, 6)]);

    let (mut d, l) = in_launcher();
    assert_eq!(key(&mut d, &l, ms(1060), 0, 8), [(LAUNCHER, 8)]);
    point(&mut d, 5, 5);
    click(&mut d, &l, 1050, 1055);
    withdraw(&mut d);
    assert!(d.take_kept(ms(1070)).is_none());
    assert_eq!(xit(&mut d, &l, 1100), []);
    assert_eq!(key(&mut d, &l, ms(1900), 0, 6), [(OLD, 6)]);
}

/// The first letter waits for the switcher's window, and then windowd reads a click from before it.
#[test]
fn a_late_click_that_drops_what_waits_does_not_get_the_end_of_the_line() {
    let (mut d, l) = desk();
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 0);
    tab_at(&mut d, &l, ms(1000));
    assert_eq!(key(&mut d, &l, ms(1060), 0, 8), []);
    let place = d.scene.as_ref().unwrap().layers.iter();
    let place = place.map(|l| l.image).find(|i| i.surface == SIDE).unwrap();
    let place = place.geometry.content;
    point(&mut d, place.x + 5, place.y + 5);
    click(&mut d, &l, 1050, 1055);
    show_at(&mut d, &l, 1090);
    assert_eq!(xit(&mut d, &l, 1100), []);
    assert_eq!(key(&mut d, &l, ms(1900), 0, 6), [(SIDE, 6)]);
}

/// The person closes the menu, and the dialog behind it goes before the menu does. Its window
/// reads the same line.
#[test]
fn a_dialog_that_goes_behind_a_closed_menu_leaves_the_keys_to_its_window() {
    let (mut d, l) = desk();
    bind_launcher(&mut d);
    publish_bar(&mut d, &l);
    dialog(&mut d, &l, 60, OLD);
    settle(&mut d);
    open_menu(&mut d, &l, 0);
    assert_eq!(key(&mut d, &l, ms(1000), 0, 0x29), []);
    for id in [60, 50] {
        d.clock(ms(1010));
        d.remove_surface(id);
        assert!(d.take_kept(ms(1010)).is_none());
    }
    assert_eq!(exit(&mut d, &l, ms(1020), 0), exit_in(OLD));
}

/// The window behind the menu goes before the person closes the menu, and no frame has shown that.
#[test]
fn what_is_behind_a_closed_menu_is_what_the_screen_shows() {
    let (mut d, l) = desk();
    bind_launcher(&mut d);
    publish_bar(&mut d, &l);
    small(&mut d, &l, SIDE);
    settle(&mut d);
    open_menu(&mut d, &l, 0);
    d.clock(ms(990));
    d.remove_surface(SIDE);
    assert_eq!(key(&mut d, &l, ms(1000), 0, 0x29), []);
    d.clock(ms(1010));
    d.remove_surface(50);
    assert!(d.take_kept(ms(1010)).is_none());
    assert_eq!(d.keys(), Some(OLD));
    assert_eq!(exit(&mut d, &l, ms(1020), 0), []);
}

/// The same with a button that comes up on the tray, and starts a program.
#[test]
fn a_late_start_that_drops_what_waits_does_not_get_the_end_of_the_line() {
    let (mut d, l) = desk();
    publish_strip(&mut d, &l, 13, sumi_proto::window::desktop::TRAY);
    present(&mut d, &l);
    tab_at(&mut d, &l, ms(900));
    d.clock(ms(910));
    answer(&mut d, &l, NEW).unwrap();
    // No frame has shown the chosen window yet, so the keys wait for it.
    point(&mut d, 500, l.height - 10);
    let button = |time, value| {
        let mut b = batch(1, &[(BUTTON, 1, value)]);
        b.input.events[0].time_ns = ms(time);
        b
    };
    d.clock(ms(1060));
    d.seat_input(&l, &button(1000, 1));
    assert_eq!(key(&mut d, &l, ms(1060), 0, 8), []);
    d.seat_input(&l, &button(1050, 0));
    small(&mut d, &l, SIDE);
    show_at(&mut d, &l, 1090);
    assert_eq!(d.keys(), Some(SIDE));
    assert_eq!(xit(&mut d, &l, 1100), []);
    assert_eq!(key(&mut d, &l, ms(1900), 0, 6), [(SIDE, 6)]);
}

/// The menu was called and no frame has shown it. What waits for it was typed after the click that
/// closes it.
#[test]
fn a_late_click_beside_an_unseen_menu_does_not_get_the_end_of_the_line() {
    let (mut d, l) = desk();
    bind_launcher(&mut d);
    publish_bar(&mut d, &l);
    present(&mut d, &l);
    point(&mut d, 500, l.height - 10);
    click(&mut d, &l, 1000, 1010);
    child(&mut d, &l, 50, BAR, sumi_proto::window::POPUP);
    assert_eq!(key(&mut d, &l, ms(1060), 0, 8), []);
    point(&mut d, 600, 400);
    click(&mut d, &l, 1050, 1055);
    menu_goes(&mut d, &l, 1070);
    assert_eq!(xit(&mut d, &l, 1100), []);
    assert_eq!(key(&mut d, &l, ms(1900), 0, 6), [(OLD, 6)]);
}

/// The line has begun in the window, and the launcher that was called has not come. A late click
/// in the window ends the launcher and takes nothing from the line.
#[test]
fn a_late_click_that_ends_an_unseen_launcher_costs_nothing() {
    let (mut d, l) = desk();
    bind_launcher(&mut d);
    assert_eq!(key(&mut d, &l, ms(1060), 0, 8), [(OLD, 8)]);
    let call = [(SPACE, 1, SUPER), (SPACE, 0, SUPER)];
    d.seat_input(&l, &at(1, ms(1070), &call));
    let place = d.scene.unwrap().layers.top().unwrap().image;
    assert_eq!(place.surface, OLD);
    let place = place.geometry.content;
    point(&mut d, place.x + 5, place.y + 5);
    click(&mut d, &l, 1050, 1055);
    assert!(!d.choosing(LAUNCHER));
    assert_eq!(xit(&mut d, &l, 1100), exit_in(OLD)[1..]);
}
