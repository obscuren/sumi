use super::*;
use crate::{
    drag::Note,
    interaction::{Action, Routing},
    state::{Geometry, Image},
};
use sumi_proto::window::admission::{Evidence, Purpose};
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
    settle(&mut d);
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

const MS: u64 = 1_000_000;
/// The desktop's question for a drag from 9, whose press was the fourth.
fn asks(purpose: Purpose) -> Evidence {
    Evidence {
        purpose,
        epoch: 88,
        serial: 4,
    }
}
fn show(d: &mut Desk, l: &AttachedDesktop, surface: u64, x: u32) {
    let mut geometry = Geometry::new((1024, 690), 160, 120).unwrap();
    (geometry.content.x, geometry.content.y) = (x, 290);
    let image = Image {
        surface,
        commit: 1,
        geometry,
    };
    // A picture does not move a window that is there already.
    d.apply_shape(surface, geometry);
    d.publish(l, image, "Title", vec![0; 160 * 120]).unwrap();
    settle(d);
}
/// A drag over 11 or over 9 itself. The button is down.
fn dragging(over: bool) -> (Desk, AttachedDesktop) {
    dragging_since(9, over)
}
fn dragging_since(began: u64, over: bool) -> (Desk, AttachedDesktop) {
    let (mut d, l) = mapped();
    show(&mut d, &l, 11, 750);
    assert!(d.raise(9));
    let to = [
        (REL, 0, -2000),
        (REL, 1, -2000),
        (REL, 0, 512),
        (REL, 1, 345),
    ];
    run(&mut d, &l, &to);
    run(&mut d, &l, &[DOWN]);
    let press = Evidence {
        purpose: Purpose::Drag,
        epoch: 1,
        serial: 4,
    };
    d.drag_start(9, 88, press, began).unwrap();
    if over {
        run(&mut d, &l, &[(REL, 0, 290)]);
        d.drag_target(11, asks(Purpose::Hover), 11).unwrap();
    }
    // Nothing to say as long as the button is down.
    assert_eq!(d.drag_notes(), []);
    (d, l)
}
/// The same, dropped on 11 at 7 ns.
fn dropped() -> (Desk, AttachedDesktop) {
    let (mut d, l) = dragging(true);
    run(&mut d, &l, &[UP]);
    assert_eq!(d.drag_notes(), [Note::Released(true)]);
    (d, l)
}
/// At `ms` after the release.
fn ask(d: &mut Desk, id: u64, purpose: Purpose, ms: u64) -> bool {
    let now = 7 + ms * MS;
    d.clock(now);
    d.drag_target(id, asks(purpose), now).is_ok()
}
const KEY_DOWN: (u16, u16, i32) = (sumi_proto::input::KEY, 4, 1);

#[test]
fn a_drop_that_is_asked_for_in_time_is_logged_as_allowed_and_no_more() {
    let (mut d, l) = dropped();
    // appd asks each client in turn. Only the window of the drop counts.
    assert!(!ask(&mut d, 9, Purpose::Drop, 399));
    assert!(!ask(&mut d, 12, Purpose::Drop, 399));
    assert_eq!(d.drag_notes(), []);
    assert!(ask(&mut d, 11, Purpose::Drop, 400));
    assert!(!ask(&mut d, 9, Purpose::Deliver, 401));
    assert!(ask(&mut d, 11, Purpose::Deliver, 650));
    assert_eq!(d.drag_notes(), [Note::Asked(400), Note::Allowed(650)]);
    // It is over.
    assert!(!ask(&mut d, 11, Purpose::Deliver, 651));
    run(&mut d, &l, &[KEY_DOWN]);
    d.clock(9000 * MS);
    d.reset_grab();
    assert_eq!(d.drag_notes(), []);
    // Not over a window that takes it.
    let (mut d, l) = dragging(false);
    run(&mut d, &l, &[UP]);
    run(&mut d, &l, &[KEY_DOWN]);
    assert_eq!(d.drag_notes(), [Note::Released(false)]);
}

#[test]
fn a_drop_out_of_time_does_not_blame_what_comes_later() {
    type Next = fn(&mut Desk, &AttachedDesktop);
    let key: Next = |d, l| drop(run(d, l, &[KEY_DOWN]));
    let click: Next = |d, l| drop(run(d, l, &[DOWN]));
    let window: Next = |d, _| d.remove_surface(11);
    let seat: Next = |d, _| d.state(state(2, false)).unwrap();
    let nothing: Next = |_, _| ();
    for next in [key, click, window, seat, nothing] {
        // appd gave up after its question, and somebody types a minute later.
        let (mut d, l) = dropped();
        assert!(ask(&mut d, 11, Purpose::Drop, 300));
        d.clock(7 + 1999 * MS);
        assert_eq!(d.drag_notes(), [Note::Asked(300)]);
        d.clock(7 + 60_000 * MS);
        next(&mut d, &l);
        assert!(!ask(&mut d, 11, Purpose::Deliver, 60_001));
        assert_eq!(d.drag_notes(), [Note::Expired(60_000)]);
    }
    // The question itself comes too late, the first one or the second one, also
    // if the time runs out between the wakeup and the answer.
    for second in [false, true] {
        for clock in [0, 2100] {
            let (mut d, l) = dropped();
            let mut purpose = Purpose::Drop;
            if second {
                assert!(ask(&mut d, 11, purpose, 1900));
                assert_eq!(d.drag_notes(), [Note::Asked(1900)]);
                purpose = Purpose::Deliver;
            }
            d.clock(7 + clock * MS);
            let late = d.drag_target(11, asks(purpose), 7 + 2100 * MS);
            assert!(late.is_err());
            run(&mut d, &l, &[KEY_DOWN]);
            assert_eq!(d.drag_notes(), [Note::Expired(2100)]);
        }
    }
}

#[test]
fn a_refused_drop_is_logged_once_and_only_for_its_own_window() {
    for second in [false, true] {
        let (mut d, l) = dropped();
        let purpose = if second {
            assert!(ask(&mut d, 11, Purpose::Drop, 100));
            assert_eq!(d.drag_notes(), [Note::Asked(100)]);
            Purpose::Deliver
        } else {
            Purpose::Drop
        };
        // A new window has the focus now. That does not end the drag.
        show(&mut d, &l, 12, 100);
        assert!(d.focused(12) && d.drag.is_some());
        assert!(!ask(&mut d, 9, purpose, 299));
        assert!(!ask(&mut d, 12, purpose, 299));
        let other = Evidence {
            serial: 5,
            ..asks(purpose)
        };
        assert!(d.drag_target(11, other, 8).is_err());
        d.drag_refused(11, asks(Purpose::Hover), 8);
        assert_eq!(d.drag_notes(), []);
        assert!(!ask(&mut d, 11, purpose, 300));
        assert!(!ask(&mut d, 11, purpose, 301));
        run(&mut d, &l, &[KEY_DOWN]);
        assert_eq!(d.drag_notes(), [Note::Refused(300)]);
    }
    // The refusal was the last line. If the drop is allowed after all, `Asked`
    // after it would read like a second drop. Here the window that the text came
    // from is on top of the other one for a moment.
    let (mut d, l) = dropped();
    show(&mut d, &l, 9, 750);
    assert!(!d.visible(11));
    assert!(!ask(&mut d, 11, Purpose::Drop, 300));
    assert_eq!(d.drag_notes(), [Note::Refused(300)]);
    show(&mut d, &l, 9, 100);
    assert!(ask(&mut d, 11, Purpose::Drop, 400));
    assert!(ask(&mut d, 11, Purpose::Deliver, 500));
    assert_eq!(d.drag_notes(), []);
    // While the button is down nothing is refused in the log.
    let (mut d, _) = dragging(true);
    assert!(!ask(&mut d, 11, Purpose::Drop, 1));
    d.drag_refused(11, asks(Purpose::Drop), 12);
    assert_eq!(d.drag_notes(), []);
}

#[test]
fn what_stops_a_drop_in_time_is_logged_whichever_it_is() {
    type Stop = fn(&mut Desk, &AttachedDesktop);
    let stops: [(&str, Stop); 7] = [
        ("key", |d, l| drop(run(d, l, &[KEY_DOWN]))),
        ("click", |d, l| drop(run(d, l, &[DOWN]))),
        ("source", |d, _| d.remove_surface(9)),
        ("target", |d, _| d.remove_surface(11)),
        ("raise", |d, _| assert!(d.raise(11))),
        ("seat", |d, _| d.state(state(2, false)).unwrap()),
        ("drag", |d, _| {
            // Not without a click, which ends the one before. It would be told.
            d.grab = Grab::Client(1);
            let press = Evidence {
                epoch: 1,
                ..asks(Purpose::Drag)
            };
            d.drag_start(9, 88, press, 8).unwrap();
        }),
    ];
    for (name, stop) in stops {
        let (mut d, l) = dropped();
        d.clock(7 + 1200 * MS);
        stop(&mut d, &l);
        assert_eq!(d.drag_notes(), [Note::Stopped(1200)], "{name}");
        // The same while the button is down is no drop.
        let (mut d, l) = dragging(true);
        d.clock(7 + 1200 * MS);
        stop(&mut d, &l);
        assert_eq!(d.drag_notes(), [], "{name}");
    }
}

#[test]
fn a_button_held_too_long_is_not_logged_as_beside_a_window() {
    for (at, expected) in [
        (35_000 * MS - 1, Note::Released(true)),
        (35_000 * MS, Note::Late(30_000)),
    ] {
        let (mut d, l) = dragging_since(5_000 * MS, true);
        d.clock(at);
        assert_eq!(d.drag_notes(), []);
        let mut up = batch(1, &[UP]);
        up.input.events[0].time_ns = at;
        d.input(&l, &up);
        assert_eq!(d.drag_notes(), [expected]);
        assert_eq!(d.drag.is_some(), expected == Note::Released(true));
    }
}

#[test]
fn the_lines_of_a_drop_are_fixed_words_and_numbers() {
    let lines = [
        Note::Released(true),
        Note::Released(false),
        Note::Late(1),
        Note::Asked(2),
        Note::Allowed(3),
        Note::Refused(4),
        Note::Expired(5),
        Note::Stopped(6),
    ]
    .map(|n| n.to_string());
    assert_eq!(
        lines,
        [
            "drop: released over a window",
            "drop: released where no window takes it",
            "drop: released too late, 1 ms after the drag began",
            "drop: the desktop asked which window gets it, seen after 2 ms",
            "drop: windowd allowed the text after 3 ms",
            "drop: windowd refused the text after 4 ms",
            "drop: out of time, seen after 5 ms",
            "drop: not allowed yet after 6 ms, then a key, a click or a change of the windows",
        ]
    );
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
    show_all(&mut d);
    let key = (sumi_proto::window::KEY, 4, 1);
    let r = run(&mut d, &l, &[(REL, 0, -300), DOWN, UP, key]);
    assert!(matches!(r.actions.as_slice(), [Action::Focus(false)]));
    // That key was for nobody, so the next one counts after a pause.
    let up = (sumi_proto::window::KEY, 4, 0);
    let mut again = batch(1, &[up, (REL, 0, 300), DOWN, UP, key]);
    for e in &mut again.input.events {
        e.time_ns += 500_000_000;
    }
    let r = d.input(&l, &again);
    let [(9, r)] = r.as_slice() else {
        panic!("{r:?}")
    };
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
    settle(&mut d);
    show_all(&mut d);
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
