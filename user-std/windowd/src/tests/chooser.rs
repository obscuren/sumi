use super::*;
use crate::{budget, observe::Grants};
use sumi_proto::{
    input::KEY,
    screen::mods,
    window::{
        admission::Component,
        desktop::{Hotkey, chooser::*},
    },
};
fn chord(key: u16) -> Hotkey {
    Hotkey {
        generation: 1,
        key,
        mods: mods::SUPER,
        action: BEGIN,
    }
}
fn actions(
    d: &mut Desk,
    l: &sumi_proto::window::AttachedDesktop,
    keys: &[(u16, i32, u16)],
) -> Vec<(u64, u64)> {
    let input = keys
        .iter()
        .map(|&(k, v, _)| (KEY, k, v))
        .collect::<Vec<_>>();
    let mut b = batch(1, &input);
    for (e, (_, _, m)) in b.input.events.iter_mut().zip(keys) {
        e.mods = *m;
    }
    let mut result = vec![];
    for (id, r) in d.input(l, &b) {
        for a in r.actions {
            if let Action::Shortcut(code) = a {
                result.push((id, code));
            }
        }
    }
    result
}
#[test]
fn launcher_takes_keys_but_the_switcher_is_always_passive() {
    let (mut d, l) = super::interaction::mapped();
    for (id, component) in [(12, Component::Launcher), (13, Component::Switcher)] {
        let geometry = budget::initial(component, (l.width, l.height), (240, 132)).unwrap();
        d.publish(
            &l,
            crate::state::Image {
                surface: id,
                geometry,
                commit: 1,
            },
            "chooser",
            vec![0; 240 * 132],
        )
        .unwrap();
        assert!(d.focused(if id == 12 { 12 } else { 9 }));
        d.remove_surface(id);
        assert!(d.focused(9));
    }
}
#[test]
fn missing_release_expires_without_accepting_the_preview() {
    let (mut d, l) = super::interaction::mapped();
    d.bind_key(10, budget::grants(Component::Switcher), &chord(TAB))
        .unwrap();
    assert_eq!(
        actions(&mut d, &l, &[(TAB, 1, mods::SUPER), (TAB, 0, mods::SUPER)]),
        [(10, BEGIN)]
    );
    let end = d.chooser_deadline();
    assert!(d.choosing(10));
    assert!(d.expire_chooser(end - 1).is_none());
    assert!(matches!(
        d.expire_chooser(end).unwrap().1.actions.as_slice(),
        [Action::Shortcut(CANCEL)]
    ));
    assert!(!d.choosing(10));
    assert!(actions(&mut d, &l, &[(0xe3, 0, 0)]).is_empty());
}
#[test]
fn switcher_sees_down_once_per_press_and_one_final_modifier_release() {
    let (mut d, l) = super::interaction::mapped();
    let g = budget::grants(Component::Switcher);
    let q = chord(TAB);
    let m = mods::SUPER;
    assert!(d.bind_key(10, Grants::default(), &q).is_err());
    assert!(d.bind_key(10, g, &chord(SPACE)).is_err());
    assert!(
        d.bind_key(
            10,
            g,
            &Hotkey {
                action: CANCEL,
                ..q.clone()
            }
        )
        .is_err()
    );
    d.bind_key(10, g, &q).unwrap();
    assert!(d.bind_key(11, g, &q).is_err());
    assert_eq!(
        actions(
            &mut d,
            &l,
            &[
                (TAB, 1, m),
                (TAB, 2, m),
                (TAB, 0, m),
                (TAB, 1, m),
                (TAB, 0, m),
                (0xe3, 0, 0),
                (0xe3, 0, 0)
            ]
        ),
        [(10, BEGIN), (10, ADVANCE), (10, ACCEPT)]
    );
    assert!(d.focused(9));
    assert_eq!(
        actions(
            &mut d,
            &l,
            &[
                (TAB, 1, m),
                (TAB, 0, m),
                (0x29, 1, m),
                (0x29, 0, m),
                (0xe3, 0, 0)
            ]
        ),
        [(10, BEGIN), (10, CANCEL)]
    );
    d.remove_surface(10);
    assert!(actions(&mut d, &l, &[(TAB, 1, m), (TAB, 0, m)]).is_empty());
    d.bind_key(11, g, &q).unwrap();
}
#[test]
fn launcher_confirm_escape_seat_reset_and_unbind_never_activate_twice() {
    let (mut d, l) = super::interaction::mapped();
    let g = budget::grants(Component::Launcher);
    let q = chord(SPACE);
    let m = mods::SUPER;
    d.bind_key(11, g, &q).unwrap();
    assert_eq!(
        actions(
            &mut d,
            &l,
            &[
                (SPACE, 1, m),
                (SPACE, 0, m),
                (0xe3, 0, 0),
                (0x28, 1, 0),
                (0x28, 0, 0)
            ]
        ),
        [(11, BEGIN), (11, ACCEPT)]
    );
    assert_eq!(
        actions(
            &mut d,
            &l,
            &[(SPACE, 1, m), (SPACE, 0, m), (0x29, 1, 0), (0x29, 0, 0)]
        ),
        [(11, BEGIN), (11, CANCEL)]
    );
    assert_eq!(
        actions(&mut d, &l, &[(0x28, 1, m), (0x28, 0, m)]),
        [(11, TERMINAL)]
    );
    assert_eq!(
        actions(&mut d, &l, &[(SPACE, 1, m), (SPACE, 0, m)]),
        [(11, BEGIN)]
    );
    let mut state = d.current.clone().unwrap();
    state.epoch += 1;
    state.enabled = false;
    d.state(state.clone()).unwrap();
    state.epoch += 1;
    state.enabled = true;
    d.state(state).unwrap();
    let mut b = batch(3, &[(KEY, 0x28, 1)]);
    b.input.events[0].mods = 0;
    assert!(
        d.input(&l, &b)
            .iter()
            .all(|(_, r)| r.actions.iter().all(|a| !matches!(a, Action::Shortcut(_))))
    );
    d.bind_key(11, g, &Hotkey { action: 0, ..q }).unwrap();
}
#[test]
fn launcher_secondary_press_only_inspects_the_visible_row() {
    use sumi_proto::input::BUTTON;
    let (mut d, l) = super::interaction::mapped();
    let component = Component::Launcher;
    d.bind_key(12, budget::grants(component), &chord(SPACE))
        .unwrap();
    assert_eq!(
        actions(
            &mut d,
            &l,
            &[(SPACE, 1, mods::SUPER), (SPACE, 0, mods::SUPER)]
        ),
        [(12, BEGIN)]
    );
    let geometry = budget::initial(component, (l.width, l.height), (448, 304)).unwrap();
    d.publish(
        &l,
        crate::state::Image {
            surface: 12,
            geometry,
            commit: 1,
        },
        "chooser",
        vec![0; 448 * 304],
    )
    .unwrap();
    let scene = d.scene.as_mut().unwrap();
    scene.x = geometry.content.x + 41;
    scene.y = geometry.content.y + 86;
    let press = batch(1, &[(BUTTON, 2, 1)]);
    let routed = d.input(&l, &press);
    assert_eq!(routed.len(), 1);
    assert_eq!(routed[0].0, 12);
    assert!(
        matches!(routed[0].1.actions.as_slice(),[Action::Input(e)] if e.len()==1 && e[0].position==Some((41,86)) && e[0].code==2)
    );
    assert!(d.choosing(12));
    d.input(&l, &batch(1, &[(BUTTON, 2, 0)]));
    d.scene.as_mut().unwrap().x = 0;
    let outside = d.input(&l, &press);
    assert_eq!(outside.len(), 1);
    assert_eq!(outside[0].0, 12);
    assert!(matches!(
        outside[0].1.actions.as_slice(),
        [Action::Shortcut(CANCEL)]
    ));
    assert!(!d.choosing(12));
}

#[test]
fn panel_opens_only_the_registered_launcher_once() {
    let (mut d, l) = super::interaction::mapped();
    assert!(d.request_launcher(1).is_err());
    d.bind_key(10, budget::grants(Component::Launcher), &chord(SPACE))
        .unwrap();
    d.request_launcher(2).unwrap();
    assert!(d.request_launcher(3).is_err());
    let (id, route) = d.take_launcher_begin().unwrap();
    assert_eq!(id, 10);
    assert!(matches!(
        route.actions.as_slice(),
        [Action::Shortcut(BEGIN)]
    ));
    assert!(d.take_launcher_begin().is_none());
    assert_eq!(actions(&mut d, &l, &[(0x29, 1, 0)]), [(10, CANCEL)]);
}

#[test]
fn launcher_starts_high_and_clips_short_lists() {
    use sumi_proto::window::desktop::{OVERLAY, Role};
    let (d, l) = super::interaction::mapped();
    let c = Component::Launcher;
    let g = budget::initial(c, (l.width, l.height), (500, 320)).unwrap();
    assert_eq!((g.content.x, g.content.y), (262, 127));
    let role = |h| {
        d.role(
            &l,
            budget::grants(c),
            1,
            &Role {
                generation: 1,
                role: OVERLAY,
                x: u32::MAX,
                y: h,
            },
            g,
        )
    };
    let shown = role(110).unwrap();
    assert_eq!(shown.hit(262, 236), crate::state::Hit::Content);
    assert_eq!(shown.hit(262, 237), crate::state::Hit::Desk);
    assert!(role(321).is_err());
    assert!(role(0).is_err());
}

#[test]
fn shift_enter_requests_a_reviewed_terminal_draft_only_in_launcher() {
    let (mut d, l) = super::interaction::mapped();
    d.bind_key(11, budget::grants(Component::Launcher), &chord(SPACE))
        .unwrap();
    assert_eq!(
        actions(
            &mut d,
            &l,
            &[
                (SPACE, 1, mods::SUPER),
                (SPACE, 0, mods::SUPER),
                (0xe3, 0, 0),
                (0x28, 1, mods::SHIFT),
                (0x28, 0, mods::SHIFT)
            ]
        ),
        [(11, BEGIN), (11, ACCEPT_TERMINAL)]
    );
    assert!(!d.choosing(11));
}

#[test]
fn launcher_and_short_switcher_leave_the_bar_visible_at_both_sizes() {
    use sumi_proto::window::desktop::{OVERLAY, Role};
    let (d, mut l) = super::interaction::mapped();
    for (w, h, top) in [(1280, 800, 147), (1920, 1200, 220)] {
        l.width = w;
        l.height = h;
        for (c, size, visible, y) in [
            (Component::Launcher, (500, 320), 320, top),
            (Component::Switcher, (400, 162), 52, (h - 52) / 2),
        ] {
            let g = budget::initial(c, (w, h), size).unwrap();
            let shown = d
                .role(
                    &l,
                    budget::grants(c),
                    1,
                    &Role {
                        generation: 1,
                        role: OVERLAY,
                        x: FIT_HEIGHT,
                        y: visible,
                    },
                    g,
                )
                .unwrap();
            let b = shown.mask.clip_bounds(shown.outer());
            assert_eq!((b.x, b.y, b.w, b.h), ((w - size.0) / 2, y, size.0, visible));
            assert!(b.y + b.h <= h - 30);
        }
    }
}
