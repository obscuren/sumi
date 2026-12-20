use super::*;
use crate::{
    interaction::{Action, Routing},
    state::{Geometry, Image},
};
pub(super) fn mapped() -> (Desk, AttachedDesktop) {
    map_with_policy(false)
}
pub(super) fn map_with_policy(policy: bool) -> (Desk, AttachedDesktop) {
    let l = AttachedDesktop {
        width: 1024,
        height: 690,
        stride: 1027,
        ..layout()
    };
    let mut d = Desk::default();
    d.state(state(1, true)).unwrap();
    let mut g = Geometry::new((1024, 690), 480, 300).unwrap();
    g.policy = policy;
    d.publish(
        &l,
        Image {
            surface: 9,
            commit: 1,
            geometry: g,
        },
        "Window",
        (0..480 * 300).collect(),
    )
    .unwrap();
    (d, l)
}
fn run(d: &mut Desk, l: &AttachedDesktop, events: &[(u16, u16, i32)]) -> Routing {
    d.input(l, &batch(d.current.as_ref().unwrap().epoch, events))
        .pop()
        .map(|(_, r)| r)
        .unwrap_or_default()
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
const DOWN: (u16, u16, i32) = (BUTTON, 1, 1);
const UP: (u16, u16, i32) = (BUTTON, 1, 0);
#[test]
fn drag_needs_a_live_source_grab_and_a_release_over_the_same_visible_target() {
    use sumi_proto::window::admission::{Evidence, Purpose};
    for stop in 0..10 {
        let (mut d, l) = mapped();
        let mut g = Geometry::new((1024, 690), 160, 120).unwrap();
        g.content.x = 750;
        g.content.y = 290;
        d.publish(
            &l,
            Image {
                surface: 11,
                commit: 1,
                geometry: g,
            },
            "Target",
            vec![0; 160 * 120],
        )
        .unwrap();
        assert!(d.raise(9));
        let press = Evidence {
            purpose: Purpose::Drag,
            epoch: 1,
            serial: 4,
        };
        let q = |purpose| Evidence {
            purpose,
            epoch: 88,
            serial: 4,
        };
        assert!(d.drag_start(9, 88, press, 8).is_err());
        run(
            &mut d,
            &l,
            &[
                (REL, 0, -2000),
                (REL, 1, -2000),
                (REL, 0, 512),
                (REL, 1, 345),
                DOWN,
            ],
        );
        d.drag_start(9, 88, press, 9).unwrap();
        assert!(d.drag_target(11, q(Purpose::Hover), 10).is_err());
        run(&mut d, &l, &[(REL, 0, 290)]);
        d.drag_target(11, q(Purpose::Hover), 11).unwrap();
        assert!(d.drag_target(11, q(Purpose::Drop), 11).is_err());
        match stop {
            1 => {
                run(&mut d, &l, &[(sumi_proto::input::KEY, 0x29, 1)]);
            }
            2 => d.state(state(2, false)).unwrap(),
            3 => d.remove_surface(11),
            4 => {
                run(&mut d, &l, &[(REL, 0, 170)]);
            }
            _ => {}
        }
        run(&mut d, &l, &[UP]);
        assert!(d.drag_target(11, q(Purpose::Deliver), 13).is_err());
        assert!(
            d.drag_target(
                11,
                Evidence {
                    epoch: 89,
                    ..q(Purpose::Drop)
                },
                14
            )
            .is_err()
        );
        assert!(d.drag_target(9, q(Purpose::Drop), 14).is_err());
        assert_eq!(
            d.drag_target(11, q(Purpose::Drop), 14).is_ok(),
            stop == 0 || stop >= 5
        );
        match stop {
            5 => d.remove_surface(9),
            6 => d.remove_surface(11),
            7 => d.state(state(2, false)).unwrap(),
            8 => {
                run(&mut d, &l, &[(sumi_proto::input::KEY, 0x29, 1)]);
            }
            9 => {
                assert!(
                    d.drag_target(11, q(Purpose::Deliver), 2_000_000_007)
                        .is_err()
                );
                continue;
            }
            _ => {}
        }
        assert!(d.drag_target(11, q(Purpose::Drop), 15).is_err());
        assert_eq!(
            d.drag_target(11, q(Purpose::Deliver), 16).is_ok(),
            stop == 0
        );
        assert!(d.drag_target(11, q(Purpose::Deliver), 17).is_err());
    }
}

#[test]
fn hover_scroll_and_relative_motion_keep_local_coordinates() {
    use sumi_proto::window::{ENTER, LEAVE, RELATIVE, RELATIVE_X, SCROLL};
    let (mut d, l) = mapped();
    d.pointer.peers.insert(9);
    let r = run(
        &mut d,
        &l,
        &[(REL, 1, 16), (REL, SCROLL, -2), (REL, 0, -300)],
    );
    let [Action::Input(events)] = r.actions.as_slice() else {
        panic!("{r:?}")
    };
    assert_eq!(
        events.iter().map(|e| e.code).collect::<Vec<_>>(),
        [ENTER, 1, SCROLL, LEAVE]
    );
    assert_eq!(events[2].position, Some((240, 0)));
    assert_eq!(events[2].value, -2);
    d.constrain(9, RELATIVE).unwrap();
    let p = d.pointer();
    let r = run(&mut d, &l, &[(REL, 0, -999)]);
    assert_eq!(d.pointer(), p);
    let [Action::Input(events)] = r.actions.as_slice() else {
        panic!()
    };
    assert_eq!((events[1].code, events[1].value), (RELATIVE_X, -999));
}
#[test]
fn escape_releases_confinement_and_swallows_repeat_and_release() {
    use sumi_proto::window::{CONFINED, FREE_POINTER, KEY};
    let (mut d, l) = mapped();
    d.pointer.peers.insert(9);
    assert!(d.constrain(8, CONFINED).is_err());
    d.constrain(9, CONFINED).unwrap();
    run(&mut d, &l, &[(REL, 0, i32::MAX), (REL, 1, i32::MIN)]);
    let c = d
        .scene
        .unwrap()
        .layers
        .top()
        .unwrap()
        .image
        .geometry
        .content;
    assert_eq!(d.pointer(), (c.x + c.w - 1, c.y));
    let r = run(
        &mut d,
        &l,
        &[(KEY, 0x29, 1), (KEY, 0x29, 2), (KEY, 0x29, 0)],
    );
    assert!(matches!(
        r.actions.as_slice(),
        [Action::Pointer(FREE_POINTER)]
    ));
    assert_eq!(d.pointer.mode, FREE_POINTER);
    d.constrain(9, CONFINED).unwrap();
    d.state(state(2, false)).unwrap();
    assert!(d.constrain(9, CONFINED).is_err());
    assert_eq!(d.pointer.mode, FREE_POINTER);
}
#[test]
fn crossing_edges_splits_extended_input_at_the_wire_limit() {
    let (mut d, l) = mapped();
    d.pointer.peers.insert(9);
    let moves = (0..64)
        .map(|i| (REL, 1, if i % 2 == 0 { 16 } else { -16 }))
        .collect::<Vec<_>>();
    let r = run(&mut d, &l, &moves);
    let sizes = r
        .actions
        .iter()
        .map(|a| match a {
            Action::Input(e) => e.len(),
            _ => panic!(),
        })
        .collect::<Vec<_>>();
    assert_eq!(sizes, [64, 32]);
}
#[test]
fn offset_survives_edges_and_title_does_not_send_input() {
    let (mut d, l) = mapped();
    let r = run(&mut d, &l, &[DOWN, (REL, 0, i32::MIN), (REL, 1, i32::MIN)]);
    assert!(r.actions.is_empty());
    assert_eq!((rect(&d).x, rect(&d).y), (0, 0));
    run(&mut d, &l, &[(REL, 0, i32::MAX), (REL, 1, i32::MAX)]);
    assert_eq!((rect(&d).x, rect(&d).y), (536, 358));
    run(&mut d, &l, &[(REL, 0, -683), (REL, 1, -597), UP]);
    assert_eq!((rect(&d).x, rect(&d).y), (96, 80));
}
#[test]
fn close_requires_matching_press_release() {
    let (mut d, l) = mapped();
    let r = run(&mut d, &l, &[(REL, 0, 219), DOWN, (REL, 0, -1), UP]);
    assert!(r.actions.is_empty());
    let r = run(&mut d, &l, &[(REL, 0, 1), DOWN, UP, UP]);
    assert!(matches!(r.actions.as_slice(), [Action::Close]));
}
#[test]
fn content_capture_outside_uses_signed_coordinates_and_event_time_position() {
    let (mut d, l) = mapped();
    let r = run(&mut d, &l, &[(REL, 1, 16), DOWN, (REL, 0, -290), UP]);
    let [Action::Input(e)] = r.actions.as_slice() else {
        panic!()
    };
    assert_eq!(e.len(), 4);
    assert_eq!(e[1].position, Some((240, 0)));
    assert_eq!(e[3].position, Some((-50, 0)));
    assert!(run(&mut d, &l, &[(REL, 0, 1)]).actions.is_empty());
}
#[test]
fn desk_click_retires_focus_until_fresh_press() {
    let (mut d, l) = mapped();
    let key = (sumi_proto::window::KEY, 4, 1);
    let r = run(&mut d, &l, &[(REL, 0, -300), DOWN, UP, key]);
    assert!(matches!(r.actions.as_slice(), [Action::Focus(false)]));
    let r = run(&mut d, &l, &[(REL, 0, 300), DOWN, UP, key]);
    assert!(matches!(
        r.actions.as_slice(),
        [Action::Focus(true), Action::Input(_)]
    ));
}
#[test]
fn reset_cancels_every_grab() {
    for (x, y) in [(0, 0), (228, 0), (242, 318), (0, 30)] {
        let (mut d, l) = mapped();
        run(&mut d, &l, &[(REL, 0, x), (REL, 1, y), DOWN]);
        d.state(state(2, false)).unwrap();
        d.state(state(3, true)).unwrap();
        let before = rect(&d);
        let r = run(&mut d, &l, &[UP, (REL, 0, 1)]);
        assert_eq!(rect(&d), before);
        for a in r.actions {
            let Action::Input(e) = a else { panic!() };
            assert!(e.iter().all(|e| e.kind == REL));
        }
    }
}
#[test]
fn unanswered_resize_clips_and_pads_while_seat_is_frozen() {
    let (mut d, l) = mapped();
    let mut px = vec![0; 1027 * 690];
    let first = d.paint(&l, &mut px).unwrap().unwrap();
    let frozen = px.clone();
    run(
        &mut d,
        &l,
        &[
            (REL, 0, 242),
            (REL, 1, 318),
            DOWN,
            (REL, 0, 64),
            (REL, 1, 48),
        ],
    );
    assert_eq!(rect(&d).w, 552);
    assert!(d.paint(&l, &mut px).unwrap().is_none());
    assert_eq!(px, frozen);
    ack(&mut d, first, true);
    for delta in [0, -90, -1000, 1000] {
        run(&mut d, &l, &[(REL, 0, delta), (REL, 1, delta)]);
        let frame = d.paint(&l, &mut px).unwrap().unwrap();
        assert_eq!(px[109 * 1027 + 100], 480);
        if rect(&d).w > 488 {
            assert_eq!(px[109 * 1027 + 580], 0xc9c8c3);
        }
        let mut full = vec![0; px.len()];
        d.scene.unwrap().draw::<false>(
            &l,
            &mut full,
            sumi_proto::screen::Rect {
                x: 0,
                y: 0,
                w: l.width,
                h: l.height,
            },
            &d.store,
            #[cfg(feature = "desktop-tests")]
            &[],
        );
        assert!(px == full);
        ack(&mut d, frame, true);
        assert!(d.paint(&l, &mut px).unwrap().is_none());
    }
    assert_eq!((rect(&d).w, rect(&d).h), (808, 610));
}
#[test]
fn pressing_exposed_content_raises_it_and_preserves_input_order() {
    let (mut d, l) = mapped();
    let mut second = Geometry::new((1024, 690), 480, 300).unwrap();
    second.content.x += 280;
    d.publish(
        &l,
        Image {
            surface: 15,
            commit: 1,
            geometry: second,
        },
        "other",
        vec![0; 480 * 300],
    )
    .unwrap();
    assert_eq!(d.front(), Some(15));
    let events = batch(
        1,
        &[
            (sumi_proto::window::KEY, 4, 1),
            (REL, 1, 80),
            DOWN,
            UP,
            (sumi_proto::window::KEY, 5, 1),
        ],
    );
    let groups = d.input(&l, &events);
    assert_eq!(d.front(), Some(9));
    let [a, b] = groups.as_slice() else {
        panic!("{groups:?}")
    };
    assert_eq!((a.0, b.0), (15, 9));
    assert!(
        matches!(a.1.actions.as_slice(),[Action::Input(keys),Action::Focus(false)] if keys.len()==1 && keys[0].code==4)
    );
    assert!(
        matches!(b.1.actions.as_slice(),[Action::Focus(true),Action::Input(inputs)] if inputs.len()==3 && inputs[2].code==5)
    );
}

#[test]
fn resize_preserves_the_opposite_edge_and_ignores_tangential_motion() {
    for (x, y, dx, dy, dw, dh) in [
        (97, 180, 10, 0, -10, 0),
        (582, 180, 0, 0, 10, 0),
        (200, 81, 0, 8, 0, -8),
        (200, 410, 0, 0, 0, 8),
        (97, 81, 10, 8, -10, -8),
        (582, 81, 0, 8, 10, -8),
        (97, 410, 10, 0, -10, 8),
        (582, 410, 0, 0, 10, 8),
    ] {
        let (mut d, l) = mapped();
        let (px, py) = d.pointer();
        run(
            &mut d,
            &l,
            &[
                (REL, 0, x - px as i32),
                (REL, 1, y - py as i32),
                DOWN,
                (REL, 0, 10),
                (REL, 1, 8),
                UP,
            ],
        );
        let r = rect(&d);
        assert_eq!(
            (r.x, r.y, r.w as i32, r.h as i32),
            (96 + dx, 80 + dy, 488 + dw, 332 + dh),
            "{x} {y}"
        );
    }
}

#[test]
fn seal_is_nine_pixels_square_on_the_focused_title_only() {
    let (mut d, l) = mapped();
    let r = rect(&d);
    let mut px = vec![0; (l.stride * l.height) as usize];
    for focused in [true, false] {
        d.scene.as_mut().unwrap().focused = focused;
        d.scene.unwrap().draw::<false>(
            &l,
            &mut px,
            r,
            &d.store,
            #[cfg(feature = "desktop-tests")]
            &[],
        );
        for y in 4..28 {
            for x in 4..26 {
                let pixel = px[((r.y + y) * l.stride + r.x + x) as usize];
                assert_eq!(
                    pixel == 0xb8432e,
                    focused && (11..20).contains(&x) && (11..20).contains(&y)
                );
            }
        }
        let c = d
            .scene
            .unwrap()
            .layers
            .top()
            .unwrap()
            .image
            .geometry
            .content;
        assert_eq!(
            px[((c.y + c.h - 1) * l.stride + c.x + c.w - 1) as usize],
            480 * 300 - 1
        );
    }
}
