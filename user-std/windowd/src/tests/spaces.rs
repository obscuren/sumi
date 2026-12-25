fn mapped() -> (Desk, AttachedDesktop) {
    super::interaction::map_with_policy(true)
}
use super::*;
use sumi_proto::{
    input::{BUTTON, KEY},
    screen::mods,
    window::*,
};
fn chord(d: &mut Desk, l: &AttachedDesktop, key: u16, shift: bool) -> Vec<(u64, Routing)> {
    let mut b = batch(1, &[(KEY, key, 1), (KEY, key, 2), (KEY, key, 0)]);
    for e in &mut b.input.events {
        e.mods = mods::SUPER | if shift { mods::SHIFT } else { 0 };
    }
    b.input.events.last_mut().unwrap().mods = 0;
    d.input(l, &b)
}
#[test]
fn reserved_shell_keys_eat_the_matching_release_but_not_ctrl_chords() {
    let (mut d, l) = mapped();
    show_all(&mut d);
    for key in [0x28, 0x2c] {
        assert!(chord(&mut d, &l, key, false).is_empty());
    }
    // Nobody has bound Super+Space, so the keys after it are for no window.
    assert!(
        d.input(&l, &batch(1, &[(KEY, 6, 1), (KEY, 6, 0)]))
            .is_empty()
    );
    // Escape gives them back, and the window hears so before the next key.
    let r = d.input(&l, &batch(1, &[(KEY, 0x29, 1)]));
    assert!(matches!(&r[..], [(_, r)] if matches!(r.actions[..], [Action::Focus(true)])));
    // The one before was lost, so the next one counts after a pause.
    d.input(&l, &batch(1, &[(KEY, 0x29, 0)]));
    let mut b = batch(1, &[(KEY, 6, 1), (KEY, 6, 2), (KEY, 6, 0)]);
    for e in &mut b.input.events {
        e.mods = mods::CTRL;
        e.time_ns += 500_000_000;
    }
    let r = d.input(&l, &b);
    assert!(matches!(r[0].1.actions.as_slice(),[Action::Input(v)] if v.len()==3))
}
#[test]
fn repeat_cannot_cross_a_temporary_desktop_switch() {
    let (mut d, l) = mapped();
    d.input(&l, &batch(1, &[(KEY, 4, 1)]));
    chord(&mut d, &l, 0x1f, false);
    chord(&mut d, &l, 0x1e, false);
    assert!(d.focused(9));
    assert!(
        d.input(&l, &batch(1, &[(KEY, 4, 2), (KEY, 4, 0)]))
            .is_empty()
    );
}
#[test]
fn desktop_hides_without_dropping_source_and_migrates_groups() {
    let (mut d, l) = mapped();
    let mut seat = vec![0; (l.stride * l.height) as usize];
    let f = d.paint(&l, &mut seat).unwrap().unwrap();
    ack(&mut d, f, true);
    let old = seat.clone();
    chord(&mut d, &l, 0x21, true);
    assert_eq!(d.front(), None);
    assert!(!d.visible(9));
    let f = d.paint(&l, &mut seat).unwrap().unwrap();
    ack(&mut d, f, true);
    assert_ne!(old, seat);
    chord(&mut d, &l, 0x21, false);
    assert!(d.focused(9));
    let f = d.paint(&l, &mut seat).unwrap().unwrap();
    ack(&mut d, f, true);
    assert_eq!(old, seat);
    assert!(d.set_desktops(0).is_err());
    assert!(d.set_desktops(17).is_err());
    d.set_desktops(1).unwrap();
    assert_eq!(d.desktop(), 1);
    assert!(d.focused(9));
    chord(&mut d, &l, 0x10, false);
    assert!(d.front().is_none());
    chord(&mut d, &l, 0x2b, false);
    assert!(d.focused(9));
    chord(&mut d, &l, 0x10, false);
    d.remove_surface(9);
    chord(&mut d, &l, 0x2b, false);
    assert!(d.front().is_none());
    assert!(d.store.is_empty());
}
#[test]
fn snap_maximise_and_fullscreen_preserve_normal_bounds_and_consume_releases() {
    let (mut d, l) = mapped();
    let g = |d: &Desk| d.scene.unwrap().layers.top().unwrap().image.geometry;
    let original = g(&d);
    for (key, shift, mode, w) in [
        (0x50, false, SNAP_LEFT, 512),
        (0x4f, false, SNAP_RIGHT, 512),
        (0x52, false, MAXIMIZED, 1024),
        (9, true, FULLSCREEN, 1024),
        (0x51, false, NORMAL, 488),
    ] {
        let routes = chord(&mut d, &l, key, shift);
        assert_eq!((g(&d).mode, g(&d).outer().w), (mode, w));
        assert!(
            routes
                .iter()
                .all(|(_, r)| r.actions.iter().all(|a| !matches!(a, Action::Input(_))))
        );
        if mode == FULLSCREEN {
            assert_eq!(g(&d).content.h, l.height);
            assert_eq!(g(&d).content.x, 0);
        }
    }
    assert_eq!(g(&d), original);
}
#[test]
fn switching_in_a_batch_never_delivers_a_key_to_the_old_desktop() {
    let (mut d, l) = mapped();
    // On screen already, so its keys do not have to wait for a frame.
    present_menu_target(&mut d, &l);
    let mut b = batch(
        1,
        &[
            (KEY, 4, 1),
            (KEY, 0x1f, 1),
            (KEY, 5, 1),
            (KEY, 0x1e, 1),
            (KEY, 6, 1),
        ],
    );
    for i in [1, 3] {
        b.input.events[i].mods = mods::SUPER;
    }
    let mut actions = |b: &SeatInput| {
        d.input(&l, b)
            .into_iter()
            .flat_map(|(_, r)| r.actions)
            .map(|a| match a {
                Action::Input(e) => e[0].code,
                Action::Focus(true) => 100,
                Action::Focus(false) => 101,
                _ => 999,
            })
            .collect::<Vec<_>>()
    };
    // Key 5 was for the empty desktop, so key 6 counts only after a pause.
    assert_eq!(actions(&b), vec![4, 101, 100]);
    for e in &mut b.input.events {
        (e.value, e.mods) = (0, 0);
    }
    assert!(!actions(&b).contains(&6));
    let mut b = batch(1, &[(KEY, 6, 1)]);
    b.input.events[0].time_ns += 500_000_000;
    assert_eq!(actions(&b), vec![6]);
}
#[test]
fn super_drags_consume_content_presses_until_the_matching_button_is_up() {
    let (mut d, l) = mapped();
    let g = |d: &Desk| {
        d.scene
            .unwrap()
            .layers
            .top()
            .unwrap()
            .image
            .geometry
            .content
    };
    for button in [1, 2] {
        let mut b = batch(
            1,
            &[
                (REL, 1, 80),
                (BUTTON, button, 1),
                (BUTTON, 3, 0),
                (REL, 0, 45),
                (REL, 1, 40),
                (BUTTON, button, 0),
            ],
        );
        b.input.events[1].mods = mods::SUPER;
        let r = d.input(&l, &b);
        assert!(r.iter().flat_map(|(_, r)| &r.actions).all(|a| match a {
            Action::Input(xs) => xs.iter().all(|e| e.kind != BUTTON),
            _ => true,
        }));
        assert!(matches!(d.grab, Grab::None));
    }
    assert_eq!((g(&d).x, g(&d).y, g(&d).w, g(&d).h), (145, 148, 525, 340));
}

#[test]
fn legacy_and_policy_resizes_keep_distinct_limits() {
    for (extended, expected) in [(false, 808), (true, 928)] {
        let (mut d, l) = super::interaction::map_with_policy(extended);
        let mut b = batch(
            1,
            &[
                (REL, 1, 80),
                (BUTTON, 2, 1),
                (REL, 0, i32::MAX),
                (BUTTON, 2, 0),
            ],
        );
        b.input.events[1].mods = mods::SUPER;
        d.input(&l, &b);
        assert_eq!(
            d.scene
                .unwrap()
                .layers
                .top()
                .unwrap()
                .image
                .geometry
                .outer()
                .w,
            expected
        );
    }
}
#[test]
fn sending_the_front_window_restores_the_previous_recipient() {
    let (mut d, l) = mapped();
    let g = d.scene.unwrap().layers.top().unwrap().image.geometry;
    d.publish(
        &l,
        crate::state::Image {
            surface: 19,
            commit: 1,
            geometry: g,
        },
        "second",
        vec![0; 480 * 300],
    )
    .unwrap();
    settle(&mut d);
    assert!(!d.visible(9));
    chord(&mut d, &l, 0x1f, true);
    assert!(d.focused(9) && !d.visible(19));
    chord(&mut d, &l, 0x2b, false);
    assert_eq!(d.desktop(), 2);
    assert!(d.focused(19) && !d.visible(9));
    chord(&mut d, &l, 0x50, true);
    assert_eq!(d.desktop(), 1);
    assert!(d.focused(9));
    chord(&mut d, &l, 0x50, true);
    assert_eq!(d.desktop(), 4);
    assert!(d.front().is_none());
    chord(&mut d, &l, 0x4f, true);
    assert_eq!(d.desktop(), 1);
    assert!(d.focused(9));
}
#[test]
fn reservation_failure_does_not_consume_a_buffer_id_or_resize_credit() {
    use crate::state::{Geometry, Surface};
    let mut g = Geometry::new((1920, 1170), 640, 400).unwrap();
    g.content = sumi_proto::screen::Rect {
        x: 0,
        y: 0,
        w: 1920,
        h: 1170,
    };
    g.mode = FULLSCREEN;
    g.policy = true;
    let req = RegisterBuffer {
        width: 1920,
        height: 1170,
        format: XRGB8888,
    };
    let mut legacy = Surface::new(1, g);
    assert_eq!(legacy.register(&req, |_| Ok(())), Err(BAD_MESSAGE));
    let mut current = Surface::negotiated(2, g, FEATURE_POLICY);
    assert_eq!(
        current.register(&req, |_| Err(sumi_proto::NO_SPACE)),
        Err(sumi_proto::NO_SPACE)
    );
    for id in 1..=2 {
        assert_eq!(
            current
                .register(&req, |n| {
                    assert_eq!(n, 8985600);
                    Ok(())
                })
                .unwrap()
                .buffer,
            id
        );
    }
    assert_eq!(
        current.register(&req, |_| Ok(())),
        Err(sumi_proto::NO_SPACE)
    );
}

#[test]
fn application_fullscreen_requires_key_and_restores_snap_or_maximize() {
    for key in [0x52, 0x4f, 0x50, 0x51] {
        let (mut d, l) = mapped();
        let current = |d: &Desk| d.scene.unwrap().layers.top().unwrap().image.geometry;
        let original = current(&d);
        chord(&mut d, &l, key, false);
        let before = current(&d);
        assert!(d.request_fullscreen(&l, 13, true).is_err());
        let fs = d.request_fullscreen(&l, 9, true).unwrap();
        assert_eq!(fs.mode, FULLSCREEN);
        assert_eq!(
            (fs.content.x, fs.content.y, fs.content.w, fs.content.h),
            (0, 0, 1024, 690)
        );
        assert_eq!(d.request_fullscreen(&l, 9, true).unwrap(), fs);
        assert_eq!(d.request_fullscreen(&l, 9, false).unwrap(), before);
        assert_eq!(d.request_fullscreen(&l, 9, false).unwrap(), before);
        d.request_fullscreen(&l, 9, true).unwrap();
        chord(&mut d, &l, 9, true);
        assert_eq!(current(&d), before);
        chord(&mut d, &l, 0x51, false);
        assert_eq!(current(&d), original);
        chord(&mut d, &l, 0x10, false);
        assert!(d.request_fullscreen(&l, 9, true).is_err());
    }
}
#[test]
fn fullscreen_does_not_bypass_a_seat_switch_or_grab() {
    let (mut d, l) = mapped();
    d.input(&l, &batch(1, &[(BUTTON, 1, 1)]));
    assert_eq!(d.request_fullscreen(&l, 9, true), Err(sumi_proto::BUSY));
    d.state(state(2, false)).unwrap();
    assert_eq!(
        d.request_fullscreen(&l, 9, true),
        Err(sumi_proto::UNAVAILABLE)
    );
}
#[test]
fn startup_fullscreen_remembers_the_unmapped_normal_window() {
    let (d, l) = mapped();
    let normal = d.scene.unwrap().layers.top().unwrap().image.geometry;
    assert!(d.initial_fullscreen(&l, normal).is_err());
    let mut empty = Desk::default();
    empty.state(state(1, true)).unwrap();
    let geometry = empty.initial_fullscreen(&l, normal).unwrap();
    let p = geometry.content;
    empty
        .publish(
            &l,
            crate::state::Image {
                surface: 77,
                commit: 1,
                geometry,
            },
            "game",
            vec![0; (p.w * p.h) as usize],
        )
        .unwrap();
    empty.remember_normal(77, normal);
    assert_eq!(empty.request_fullscreen(&l, 77, false), Ok(normal));
}

#[test]
fn frame_buttons_require_matching_release_and_share_keyboard_placement() {
    let (mut d, l) = mapped();
    let mut seat = vec![0; (l.stride * l.height) as usize];
    let geometry = |d: &Desk| d.scene.unwrap().layers.top().unwrap().image.geometry;
    let original = geometry(&d);
    let click = |d: &mut Desk, offset, value| {
        let r = geometry(d).outer();
        let s = d.scene.as_mut().unwrap();
        s.x = r.x + r.w - offset;
        s.y = r.y + 16;
        d.seat_input(&l, &batch(1, &[(BUTTON, 1, value)]))
    };
    click(&mut d, 36, 1);
    click(&mut d, 36, 0);
    assert_eq!(geometry(&d), original);
    d.scene.as_mut().unwrap().y = 300;
    let f = d.paint(&l, &mut seat).unwrap().unwrap();
    ack(&mut d, f, true);
    let r = original.outer();
    let pixel = |offset: u32, y: u32| seat[((r.y + y) * l.stride + r.x + r.w - offset) as usize];
    let ink = pixel(16, 15); // centre of the original close cross
    assert_eq!(pixel(36, 12), ink);
    assert_eq!(pixel(56, 19), ink);
    assert_ne!(pixel(36, 15), ink);
    assert_ne!(pixel(56, 15), ink);
    click(&mut d, 36, 1);
    click(&mut d, 56, 0);
    assert_eq!(geometry(&d), original);
    for mode in [MAXIMIZED, NORMAL] {
        let before = geometry(&d);
        click(&mut d, 36, 1);
        assert_eq!(geometry(&d), before);
        let routes = click(&mut d, 36, 0);
        assert_eq!(geometry(&d).mode, mode);
        assert!(
            routes
                .iter()
                .any(|(id, r)| *id == 9 && r.geometry == Some(geometry(&d)))
        );
        assert!(routes.iter().all(|(_, r)| r.actions.is_empty()));
        let f = d.paint(&l, &mut seat).unwrap().unwrap();
        ack(&mut d, f, true);
    }
    assert_eq!(geometry(&d), original);
    click(&mut d, 56, 1);
    let routes = click(&mut d, 56, 0);
    assert_eq!(d.front(), None);
    assert!(
        routes
            .iter()
            .any(|(id, r)| *id == 9 && matches!(r.actions.as_slice(), [Action::Focus(false)]))
    );
    chord(&mut d, &l, 0x2b, false);
    assert_eq!(geometry(&d), original);
    assert!(d.focused(9));
}

#[test]
fn legacy_frame_offers_minimize_without_unsupported_resize_policy() {
    use crate::state::Hit;
    let (d, _) = super::interaction::mapped();
    let g = d.scene.unwrap().layers.top().unwrap().image.geometry;
    let r = g.outer();
    assert_eq!(g.hit(r.x + r.w - 16, r.y + 16), Hit::Close);
    assert_eq!(g.hit(r.x + r.w - 36, r.y + 16), Hit::Minimize);
    assert_eq!(g.hit(r.x + r.w - 56, r.y + 16), Hit::Title);
}

#[test]
fn frame_menu_selects_the_clicked_window_and_consumes_pointer_input() {
    let (mut d, l) = mapped();
    let mut image = d.scene.unwrap().layers.top().unwrap().image;
    image.surface = 10;
    image.geometry.content.y += 120;
    d.publish(&l, image, "Other", vec![0; 480 * 300]).unwrap();
    settle(&mut d);
    assert!(d.focused(10));
    let (x, y) = d.pointer();
    let open = batch(1, &[(BUTTON, 2, 1), (BUTTON, 2, 0)]);
    present_menu_target(&mut d, &l);
    let routes = d.input(&l, &open);
    assert!(d.menu_open() && d.focused(9));
    assert!(
        routes
            .iter()
            .flat_map(|(_, r)| &r.actions)
            .all(|a| matches!(a, Action::Focus(_)))
    );
    // Close is the last row after the header, the sixth of a window at its normal place.
    let click = batch(
        1,
        &[(REL, 0, 20), (REL, 1, 167), (BUTTON, 1, 1), (BUTTON, 1, 0)],
    );
    let routes = d.input(&l, &click);
    assert_eq!(d.pointer(), (x + 20, y + 167));
    assert!(!d.menu_open());
    assert_eq!(
        routes
            .iter()
            .flat_map(|(id, r)| r.actions.iter().map(move |a| (*id, a)))
            .filter(|(_, a)| matches!(a, Action::Close))
            .map(|(id, _)| id)
            .collect::<Vec<_>>(),
        [9]
    );
    assert!(
        routes
            .iter()
            .all(|(_, r)| r.actions.iter().all(|a| !matches!(a, Action::Input(_))))
    );
}

/// A desk with one window in this mode, and its menu open.
fn with_menu(mode: u8) -> (Desk, AttachedDesktop) {
    let (mut d, l) = mapped();
    present_menu_target(&mut d, &l);
    let (key, shift) = match mode {
        MAXIMIZED => (0x52, false),
        FULLSCREEN => (9, true),
        SNAP_LEFT => (0x50, false),
        SNAP_RIGHT => (0x4f, false),
        _ => (0x51, false),
    };
    chord(&mut d, &l, key, shift);
    chord(&mut d, &l, 0x29, false);
    assert!(d.menu_open());
    (d, l)
}
const MODES: [u8; 5] = [NORMAL, MAXIMIZED, FULLSCREEN, SNAP_LEFT, SNAP_RIGHT];
/// The window's place, and what it was asked to do.
fn after(
    d: &mut Desk,
    l: &AttachedDesktop,
    keys: &[u16],
) -> (Option<crate::state::Geometry>, Option<&'static str>) {
    let mut asked = None;
    for key in keys {
        let routes = d.input(l, &batch(1, &[(KEY, *key, 1), (KEY, *key, 0)]));
        let mut actions = routes.iter().flat_map(|(_, r)| &r.actions);
        asked = asked.or(actions.find_map(|a| match a {
            Action::Close => Some("close"),
            Action::Dismiss => Some("detach"),
            _ => None,
        }));
    }
    let scene = d.scene.unwrap();
    (scene.layers.top().map(|w| w.image.geometry), asked)
}
#[test]
fn each_row_of_the_window_menu_does_something() {
    for mode in MODES {
        let (d, _) = with_menu(mode);
        let rows = d.scene.unwrap().menu.unwrap().bounds.h / 26 - 1;
        assert!(rows >= 5, "{mode}");
        for row in 0..rows as usize {
            let (mut d, l) = with_menu(mode);
            let before = after(&mut d, &l, &[]);
            let keys: Vec<u16> = std::iter::repeat_n(0x51, row).chain([0x28]).collect();
            assert_ne!(after(&mut d, &l, &keys), before, "mode {mode}, row {row}");
            assert!(!d.menu_open());
        }
        // The last one is Close, and Up goes there from the first. So does End.
        for key in [0x52, 0x4d] {
            let (mut d, l) = with_menu(mode);
            assert_eq!(after(&mut d, &l, &[key, 0x28]).1, Some("close"), "{key:#x}");
        }
    }
}
#[test]
fn the_window_menu_has_the_rows_that_people_know() {
    let all = [
        "Restore",
        "Minimise",
        "Maximise",
        "Fullscreen",
        "To next workspace",
        "Detach",
        "Close",
    ];
    for mode in MODES {
        let (mut d, l) = with_menu(mode);
        let missing = match mode {
            NORMAL => "Restore",
            MAXIMIZED => "Maximise",
            FULLSCREEN => "Fullscreen",
            _ => "",
        };
        let rows: Vec<_> = all.into_iter().filter(|row| *row != missing).collect();
        assert_eq!(d.scene.unwrap().menu.unwrap().names(), rows);
        // There is no other workspace to go to.
        d.set_desktops(1).unwrap();
        after(&mut d, &l, &[0x29]);
        chord(&mut d, &l, 0x29, false);
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| !row.contains("next"))
            .collect();
        assert_eq!(d.scene.unwrap().menu.unwrap().names(), rows);
    }
}
#[test]
fn a_window_that_keeps_its_place_is_offered_no_other() {
    let (mut d, l) = with_menu(NORMAL);
    after(&mut d, &l, &[0x29]);
    let layers = &mut d.scene.as_mut().unwrap().layers;
    layers.top_mut().unwrap().image.geometry.policy = false;
    chord(&mut d, &l, 0x29, false);
    let rows = d.scene.unwrap().menu.unwrap().names();
    assert_eq!(rows, ["Minimise", "To next workspace", "Detach", "Close"]);
}
#[test]
fn a_letter_of_the_window_menu_means_the_same_for_each_window() {
    for mode in MODES {
        for (key, wanted) in [
            (0x15, Some(NORMAL)),
            (0x10, Some(MAXIMIZED)),
            // Out of it, if it is there already.
            (
                9,
                Some(if mode == FULLSCREEN {
                    NORMAL
                } else {
                    FULLSCREEN
                }),
            ),
            (0x11, None),
            (0x1a, None),
        ] {
            let (mut d, l) = with_menu(mode);
            let (window, asked) = after(&mut d, &l, &[key]);
            assert_eq!(window.map(|g| g.mode), wanted, "{key:#x} in {mode}");
            assert!(asked.is_none() && !d.menu_open());
        }
        for (key, wanted) in [(6, "close"), (0x1b, "detach")] {
            let (mut d, l) = with_menu(mode);
            assert_eq!(after(&mut d, &l, &[key]).1, Some(wanted));
        }
    }
}
#[test]
fn frame_menu_cancels_drag_outside_click_and_target_loss() {
    let (mut d, l) = mapped();
    present_menu_target(&mut d, &l);
    d.input(
        &l,
        &batch(1, &[(BUTTON, 2, 1), (REL, 0, 23), (BUTTON, 2, 0)]),
    );
    assert!(!d.menu_open());
    let open = batch(1, &[(BUTTON, 2, 1), (BUTTON, 2, 0)]);
    d.input(&l, &open);
    assert!(d.menu_open());
    let routes = d.input(
        &l,
        &batch(
            1,
            &[(REL, 0, -60), (REL, 1, 60), (BUTTON, 1, 1), (BUTTON, 1, 0)],
        ),
    );
    assert!(!d.menu_open());
    assert!(routes.iter().all(|(_, r)| r.actions.is_empty()));
    d.input(&l, &batch(1, &[(REL, 1, -60)]));
    d.input(&l, &open);
    assert!(d.menu_open());
    d.remove_surface(9);
    assert!(!d.menu_open());
}

fn present_menu_target(d: &mut Desk, l: &AttachedDesktop) {
    let mut seat = vec![0; (l.stride * l.height) as usize];
    let f = d.paint(l, &mut seat).unwrap().unwrap();
    ack(d, f, true);
}

#[test]
fn frame_menu_maximises_and_moves_beyond_four_workspaces() {
    let (mut d, l) = mapped();
    d.set_desktops(6).unwrap();
    chord(&mut d, &l, 0x29, false);
    let actions = d.input(&l, &batch(1, &[(KEY, 0x10, 1), (KEY, 0x10, 0)]));
    assert_eq!(actions[0].1.geometry.unwrap().mode, MAXIMIZED);
    for desktop in 1..=5 {
        chord(&mut d, &l, 0x29, false);
        let actions = d.input(&l, &batch(1, &[(KEY, 0x1a, 1), (KEY, 0x1a, 0)]));
        assert!(matches!(
            actions[0].1.actions.as_slice(),
            [Action::Focus(false)]
        ));
        assert_eq!(d.front(), None);
        chord(&mut d, &l, 0x2b, false);
        assert!(d.focused(9));
        assert_eq!(d.desktop(), desktop + 1);
    }
}

#[test]
fn frame_menu_requires_matching_release_for_close() {
    let (mut d, l) = mapped();
    present_menu_target(&mut d, &l);
    let press = batch(
        1,
        &[
            (BUTTON, 2, 1),
            (BUTTON, 2, 0),
            (REL, 0, 20),
            (REL, 1, 167),
            (BUTTON, 1, 1),
        ],
    );
    let actions = d.input(&l, &press);
    assert!(d.menu_open());
    assert!(actions.iter().all(|(_, r)| r.actions.is_empty()));
    let actions = d.input(&l, &batch(1, &[(REL, 1, 26), (BUTTON, 1, 0)]));
    assert!(!d.menu_open());
    assert!(actions.iter().all(|(_, r)| r.actions.is_empty()));
}

#[test]
fn keyboard_menu_keeps_its_target_after_a_desktop_click() {
    let (mut d, l) = mapped();
    present_menu_target(&mut d, &l);
    d.input(
        &l,
        &batch(
            1,
            &[
                (REL, 0, -900),
                (REL, 1, -600),
                (BUTTON, 1, 1),
                (BUTTON, 1, 0),
            ],
        ),
    );
    assert!(!d.focused(9));
    chord(&mut d, &l, 0x29, false);
    assert!(d.menu_open());
    let actions = d.input(&l, &batch(1, &[(KEY, 0x10, 1), (KEY, 0x10, 0)]));
    assert!(
        actions
            .iter()
            .any(|(id, r)| *id == 9 && r.geometry.is_some_and(|g| g.mode == MAXIMIZED))
    );
    assert!(!d.focused(9));
    assert!(actions.iter().all(|(_, r)| r.actions.is_empty()));
}

#[test]
fn menu_resets_held_keys_before_swallowing_releases() {
    for keyboard in [false, true] {
        for release_inside in [false, true] {
            let (mut d, l) = mapped();
            present_menu_target(&mut d, &l);
            let press = batch(1, &[(KEY, 4, 1)]);
            let release = batch(1, &[(KEY, 4, 0)]);
            let sent = |r: &[(u64, Routing)]| {
                r.iter().any(|(id, r)| {
                    *id == 9 && r.actions.iter().any(|a| matches!(a, Action::Input(_)))
                })
            };
            assert!(sent(&d.input(&l, &press)));
            let open = if keyboard {
                chord(&mut d, &l, 0x29, false)
            } else {
                d.input(&l, &batch(1, &[(BUTTON, 2, 1), (BUTTON, 2, 0)]))
            };
            assert!(d.menu_open() && d.focused(9));
            assert_eq!(
                open.iter()
                    .filter(
                        |(id, r)| *id == 9 && matches!(r.actions.as_slice(), [Action::Focus(true)])
                    )
                    .count(),
                1
            );
            if release_inside {
                assert!(!sent(&d.input(&l, &release)));
            }
            d.input(&l, &batch(1, &[(KEY, 0x29, 1), (KEY, 0x29, 0)]));
            assert!(!d.menu_open() && d.focused(9));
            if !release_inside {
                assert!(!sent(&d.input(&l, &release)));
            }
            assert!(sent(&d.input(&l, &press)));
            assert!(sent(&d.input(&l, &release)));
        }
    }
}
