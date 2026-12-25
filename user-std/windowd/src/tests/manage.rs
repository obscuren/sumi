use super::*;
use crate::{
    observe::Grants,
    state::{Geometry, Image},
};
use sumi_proto::window::{FULLSCREEN, MAXIMIZED, NORMAL, desktop::*};
fn setup() -> (Desk, AttachedDesktop, Grants) {
    let (d, l) = super::interaction::map_with_policy(true);
    (
        d,
        l,
        Grants {
            fields: GEOMETRY,
            roles: (1 << BACKGROUND) | (1 << OVERLAY) | (1 << PANEL),
            operations: u16::MAX,
            ..Default::default()
        },
    )
}
fn operation(operation: u8, value: u8) -> Manage {
    Manage {
        generation: 7,
        operation,
        value,
        target: if operation == SWITCH { 0 } else { 9 },
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    }
}
fn rect(d: &Desk) -> sumi_proto::screen::Rect {
    d.scene
        .unwrap()
        .layers
        .top()
        .unwrap()
        .image
        .geometry
        .outer()
}
fn role(
    d: &Desk,
    l: &AttachedDesktop,
    r: Grants,
    role: u8,
    x: u32,
    y: u32,
) -> Result<Geometry, Status> {
    let mut g = Geometry::new((l.width, l.height), 160, 100)?;
    g.policy = true;
    d.role(
        l,
        r,
        7,
        &Role {
            generation: 7,
            role,
            x,
            y,
        },
        g,
    )
}
fn add(d: &mut Desk, l: &AttachedDesktop, geometry: Geometry, id: u64) {
    let c = geometry.content;
    d.publish(
        l,
        Image {
            surface: id,
            commit: 1,
            geometry,
        },
        "role",
        vec![0; (c.w * c.h) as usize],
    )
    .unwrap();
    d.reflow(l);
    settle(d);
}

#[test]
fn tray_and_panel_receive_clicks_without_changing_the_key_window() {
    use crate::{budget, interaction::Action};
    use sumi_proto::{input::KEY, window::admission::Component};
    let (mut d, l, g) = setup();
    let screen = (l.width, l.height);
    let tray = budget::initial(Component::Tray, screen, (160, 30)).unwrap();
    add(&mut d, &l, tray, 22);
    add(
        &mut d,
        &l,
        budget::initial(Component::Panel, screen, (160, 30)).unwrap(),
        21,
    );
    d.pointer.peers.extend([21, 22]);
    // The host can map first. It must remain above the bar after replacement.
    for (x, id) in [(tray.content.x + 10, 22), (10, 21)] {
        let scene = d.scene.as_mut().unwrap();
        scene.x = x;
        scene.y = l.height - 6;
        let events = d.input(
            &l,
            &batch(
                1,
                &[
                    (BUTTON, 1, 1),
                    (REL, 1, -50),
                    (BUTTON, 1, 0),
                    (KEY, 4, 1),
                    (KEY, 4, 0),
                ],
            ),
        );
        let mut received = Vec::new();
        for (target, r) in events {
            for a in r.actions {
                match a {
                    Action::Input(v) => {
                        for input in v {
                            if input.kind == KEY {
                                assert_eq!(target, 9);
                            } else {
                                assert_eq!(target, id);
                            }
                            if input.kind == BUTTON {
                                received.push((input.value, input.position.unwrap().1));
                            }
                        }
                    }
                    _ => panic!("unexpected {a:?}"),
                }
            }
        }
        assert_eq!(received, [(1, 24), (0, -26)]);
        assert_eq!(d.pointer.hover, None);
        assert!(d.focused(9));
        // The passive owner must see its release even if Super+Esc
        // arrives during the drag. The next click belongs to the app.
        d.scene.as_mut().unwrap().y = l.height - 6;
        d.input(&l, &batch(1, &[(BUTTON, 1, 1)]));
        assert_eq!(d.pointer.capture, Some((id, 1)));
        let mut menu = batch(1, &[(KEY, 0x29, 1), (KEY, 0x29, 0)]);
        menu.input.events[0].mods = sumi_proto::screen::mods::SUPER;
        assert!(d.input(&l, &menu).is_empty());
        assert!(!d.menu_open());
        let release = d.input(&l, &batch(1, &[(BUTTON, 1, 0)]));
        assert_eq!(release[0].0, id);
        assert!(d.pointer.capture.is_none());
        let scene = d.scene.as_mut().unwrap();
        let c = scene.layers.top().unwrap().image.geometry.content;
        scene.x = c.x + 10;
        scene.y = c.y + 10;
        d.pointer.peers.insert(9);
        let app = d.input(
            &l,
            &batch(1, &[(REL, 0, 1), (BUTTON, 1, 1), (BUTTON, 1, 0)]),
        );
        assert_eq!(d.pointer.hover, Some(9));
        assert!(app.iter().all(|(target, _)| *target == 9));
        assert!(app.iter().any(|(_, r)| r.actions.iter().any(
            |a| matches!(a, Action::Input(v) if v.iter().any(|i| i.kind == BUTTON && i.value == 1))
        )));
        d.pointer.peers.remove(&9);
    }
    d.manage(&l, g, 7, &operation(SET_STATE, FULLSCREEN))
        .unwrap();
    d.reflow(&l);
    assert!(!d.visible(21) && !d.visible(22));
    d.scene.as_mut().unwrap().y = l.height - 1;
    let events = d.input(&l, &batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]));
    assert!(events.iter().all(|(id, _)| *id == 9));
}
#[test]
fn bar_alone_accepts_input_and_drops_capture_across_seat_loss() {
    use crate::interaction::Action;
    let (mut d, l, g) = setup();
    let panel = role(&d, &l, g, PANEL, 0, 30).unwrap();
    add(&mut d, &l, panel, 21);
    d.remove_surface(9);
    d.scene.as_mut().unwrap().y = l.height - 1;
    let events = d.input(&l, &batch(1, &[(BUTTON, 1, 1)]));
    assert!(
        events
            .iter()
            .any(|(id, r)| *id == 21 && matches!(r.actions.as_slice(), [Action::Input(_)]))
    );
    assert_eq!(d.front(), None);
    d.state(state(2, false)).unwrap();
    d.state(state(3, true)).unwrap();
    let events = d.input(&l, &batch(3, &[(BUTTON, 1, 0)]));
    assert!(events.iter().all(|(_, r)| r.actions.is_empty()));
}

#[test]
fn tiler_is_bound_to_operation_session_and_target() {
    let (mut d, l, mut g) = setup();
    g.operations = 1 << SET_RECT;
    g.target = Some(9);
    let request = Manage {
        x: 20,
        y: 12,
        w: 464,
        h: 280,
        ..operation(SET_RECT, 0)
    };
    let old = rect(&d);
    for q in [
        Manage {
            generation: 6,
            ..request.clone()
        },
        Manage {
            target: 22,
            ..request.clone()
        },
        Manage {
            w: 9999,
            ..request.clone()
        },
        operation(CLOSE, 0),
        operation(ACTIVATE, 0),
        operation(SET_STATE, MINIMIZED),
    ] {
        assert!(d.manage(&l, g, 7, &q).is_err());
        assert_eq!(rect(&d), old);
    }
    d.manage(&l, g, 7, &request).unwrap();
    let b = rect(&d);
    assert_eq!((b.x, b.y, b.w, b.h), (20, 12, 464, 280));
    assert_eq!(d.placements[&9].outer(), b);
    assert!(d.close_requests.is_empty());
}
#[test]
fn move_switch_minimize_activate_and_close_use_membership_and_never_terminate() {
    let (mut d, l, g) = setup();
    d.manage(&l, g, 7, &operation(MOVE_TO, 3)).unwrap();
    assert!(!d.visible(9));
    let r = Grants {
        operations: 1 << ACTIVATE,
        ..g
    };
    assert!(d.manage(&l, r, 7, &operation(ACTIVATE, 0)).is_err());
    d.manage(&l, g, 7, &operation(SWITCH, 3)).unwrap();
    assert!(d.focused(9));
    d.manage(&l, g, 7, &operation(SET_STATE, MINIMIZED))
        .unwrap();
    assert!(!d.visible(9));
    d.manage(&l, r, 7, &operation(ACTIVATE, 0)).unwrap();
    for _ in 0..2 {
        d.manage(&l, g, 7, &operation(CLOSE, 0)).unwrap();
    }
    assert!(d.focused(9));
    assert_eq!(d.close_requests.len(), 1);
}
#[test]
fn panel_reserves_only_while_mapped_and_fullscreen_covers_it() {
    let (mut d, l, g) = setup();
    d.manage(&l, g, 7, &operation(SET_STATE, MAXIMIZED))
        .unwrap();
    let panel = role(&d, &l, g, PANEL, 0, 30).unwrap();
    assert_eq!(rect(&d).h, l.height);
    add(&mut d, &l, panel, 21);
    assert_eq!(rect(&d).h, l.height - 30);
    assert!(role(&d, &l, g, PANEL, 0, 30).is_err());
    assert!(d.focused(9) && d.visible(21));
    d.manage(&l, g, 7, &operation(SET_STATE, FULLSCREEN))
        .unwrap();
    d.reflow(&l);
    assert!(!d.visible(21));
    assert_eq!(rect(&d).h, l.height);
    d.manage(&l, g, 7, &operation(SET_STATE, MAXIMIZED))
        .unwrap();
    d.detach_role(21);
    assert!(!d.store.contains_key(&21) && !d.visible(21));
    d.reflow(&l);
    assert_eq!(rect(&d).h, l.height);
}
#[test]
fn overlays_and_desktop_are_click_through_outside_ordinary_order() {
    let (mut d, l, g) = setup();
    for r in [OVERLAY, BACKGROUND, PANEL, TRAY] {
        assert!(role(&d, &l, Grants::default(), r, 0, 0).is_err());
    }
    let bg = role(&d, &l, g, BACKGROUND, 0, 0).unwrap();
    let top = role(&d, &l, g, OVERLAY, 130, 130).unwrap();
    assert!(role(&d, &l, g, OVERLAY, l.width - 1, 0).is_err());
    add(&mut d, &l, top, 12);
    add(&mut d, &l, bg, 13);
    assert!(d.raise(9));
    assert_eq!(
        d.scene
            .unwrap()
            .layers
            .iter()
            .map(|w| w.image.surface)
            .collect::<Vec<_>>(),
        [13, 9, 12]
    );
    assert_eq!(d.window_at(141, 150), Some(9));
    assert_eq!(d.enumerate(g, FIELDS).len(), 1);
    d.manage(&l, g, 7, &operation(SWITCH, 2)).unwrap();
    assert!(!d.visible(9) && d.visible(12) && d.visible(13));
    assert_eq!(d.front(), None);
    d.manage(&l, g, 7, &operation(SWITCH, 1)).unwrap();
    assert!(d.focused(9));
    assert!(
        d.manage(
            &l,
            g,
            7,
            &Manage {
                target: 12,
                ..operation(CLOSE, 0)
            }
        )
        .is_err()
    );
    d.manage(&l, g, 7, &operation(SET_STATE, NORMAL)).unwrap();
}

#[test]
fn broker_reopen_restores_only_the_bound_surface() {
    let (mut d, l, g) = setup();
    d.manage(&l, g, 7, &operation(SET_STATE, MINIMIZED))
        .unwrap();
    d.manage(&l, g, 7, &operation(SWITCH, 3)).unwrap();
    assert!(d.reopen_bound(&l, 7, 999).is_err());
    assert_eq!(d.desktop(), 3);
    assert!(!d.visible(9));
    d.reopen_bound(&l, 7, 9).unwrap();
    assert!(d.focused(9));
    assert!(d.visible(9));
}

#[test]
fn overlapping_roots_survive_parking_fullscreen_and_replacement() {
    let (mut d, l, g) = setup();
    let mut second = Geometry::new((l.width, l.height), 340, 220).unwrap();
    second.policy = true;
    second.content.x = 400;
    let mut third = second;
    third.content.x = 600;
    add(&mut d, &l, second, 10);
    add(&mut d, &l, third, 11);
    assert!((9..=11).all(|id| d.visible(id)));
    assert_eq!(d.enumerate(g, GEOMETRY).len(), 3);
    assert!(d.raise(9));
    d.manage(&l, g, 7, &operation(SET_STATE, FULLSCREEN))
        .unwrap();
    d.reflow(&l);
    assert!(d.visible(9) && !d.visible(10) && !d.visible(11));
    d.manage(&l, g, 7, &operation(MOVE_TO, 3)).unwrap();
    assert!(!d.visible(9) && d.visible(10) && d.visible(11));
    assert_eq!(d.retained_pixels(9), 480 * 300);
    for id in 9..=11 {
        d.remove_surface(id);
        assert_eq!(d.retained_pixels(id), 0);
    }
    assert!(d.store.is_empty());
    add(&mut d, &l, third, 12);
    assert!(d.visible(12));
}

#[test]
fn reused_window_id_rejects_management_from_the_previous_generation() {
    let (mut old, _, grants) = setup();
    let mut observer = crate::observe::Observer::default();
    observer.grants = grants;
    let query = Observe {
        generation: 7,
        query: LIST,
        fields: GEOMETRY,
        x: 0,
        y: 0,
    };
    let id = observer.query(&old, 7, &query).unwrap().unwrap().items[0].id;
    let stale = Manage {
        target: id,
        ..operation(SET_STATE, MINIMIZED)
    };
    old.remove_surface(id);
    let (mut new, layout, grants) = setup();
    assert!(new.visible(id));
    assert_eq!(
        new.manage(&layout, grants, 8, &stale),
        Err(sumi_proto::UNAVAILABLE)
    );
    assert!(new.visible(id));
    new.manage(
        &layout,
        grants,
        8,
        &Manage {
            generation: 8,
            ..stale
        },
    )
    .unwrap();
    assert!(!new.visible(id));
}

#[test]
fn tray_clip_releases_empty_cells_to_the_real_panel() {
    use crate::{budget, state::Hit};
    use sumi_proto::window::admission::Component;
    let (mut d, l, _) = setup();
    let tray = budget::initial(Component::Tray, (l.width, l.height), (160, 30)).unwrap();
    let clip = |y| {
        d.role(
            &l,
            budget::grants(Component::Tray),
            7,
            &Role {
                generation: 7,
                role: TRAY,
                x: 212,
                y,
            },
            tray,
        )
    };
    let one = clip(130).unwrap();
    let x = l.width - 212;
    assert_eq!(one.hit(x - 31, l.height - 10), Hit::Desk);
    assert_eq!(one.hit(x - 30, l.height - 10), Hit::Content);
    assert_eq!(clip(160).unwrap().hit(x - 1, l.height - 10), Hit::Desk);
    assert!(clip(161).is_err());
    let empty = clip(160).unwrap();
    let panel = budget::initial(Component::Panel, (l.width, l.height), (160, 30)).unwrap();
    add(&mut d, &l, panel, 21);
    add(&mut d, &l, one, 22);
    let at = |d: &mut Desk, x| {
        let scene = d.scene.as_mut().unwrap();
        scene.x = x;
        scene.y = l.height - 10;
        crate::pointer::Pointer::passive_at(scene)
            .unwrap()
            .image
            .surface
    };
    assert_eq!(at(&mut d, x - 30), 22);
    assert_eq!(at(&mut d, x - 31), 21);
    d.apply_shape(22, empty);
    assert_eq!(at(&mut d, x - 30), 21);
}

#[test]
fn cascade_uses_first_free_origin_and_keeps_panel_clear() {
    let (mut d, l, _) = setup();
    let mut second = Geometry::new((l.width, l.height), 480, 300).unwrap();
    d.cascade(&l, &mut second);
    assert_eq!((second.outer().x, second.outer().y), (128, 112));
    add(&mut d, &l, second, 22);
    let mut third = Geometry::new((l.width, l.height), 480, 300).unwrap();
    d.cascade(&l, &mut third);
    assert_eq!((third.outer().x, third.outer().y), (160, 144));
    let panel = crate::budget::initial(
        sumi_proto::window::admission::Component::Panel,
        (l.width, l.height),
        (160, 30),
    )
    .unwrap();
    add(&mut d, &l, panel, 23);
    // With only one vertical step available, a third root must still
    // cascade horizontally instead of covering the first title again.
    let mut edit = Geometry::new((l.width, l.height), 480, l.height - 174).unwrap();
    d.cascade(&l, &mut edit);
    assert_eq!((edit.outer().x, edit.outer().y), (160, 112));
    let mut tall = Geometry::new((l.width, l.height), 480, 600).unwrap();
    d.cascade(&l, &mut tall);
    assert_eq!(tall.outer().y + tall.outer().h, l.height - 30);
}

#[test]
fn clipped_launcher_rows_do_not_occlude_normal_windows() {
    use sumi_proto::window::admission::Component;
    let (mut d, l, _) = setup();
    let mut root = Geometry::new((l.width, l.height), 180, 110).unwrap();
    root.content.x = 320;
    root.content.y = 290;
    add(&mut d, &l, root, 20);
    let mut overlay =
        crate::budget::initial(Component::Launcher, (l.width, l.height), (500, 320)).unwrap();
    add(&mut d, &l, overlay, 21);
    assert!(!d.visible(20));
    overlay.mask = crate::state::Mask::overlay(500, 110);
    add(&mut d, &l, overlay, 21);
    assert!(d.visible(20));
}

#[test]
fn snapped_windows_respect_a_late_panel_on_either_side() {
    use sumi_proto::window::{SNAP_LEFT, SNAP_RIGHT};
    for mode in [SNAP_LEFT, SNAP_RIGHT] {
        let (mut d, l, g) = setup();
        d.manage(&l, g, 7, &operation(SET_STATE, mode)).unwrap();
        let panel = role(&d, &l, g, PANEL, 0, 30).unwrap();
        add(&mut d, &l, panel, 21);
        assert_eq!(rect(&d).h, l.height - 30);
        assert!(d.visible(21));
    }
}
