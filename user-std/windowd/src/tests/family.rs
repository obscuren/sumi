use super::*;
use crate::{
    family::*,
    state::{Geometry, Image},
};
use sumi_proto::input::{BUTTON, KEY};
use sumi_proto::window::*;
#[test]
fn only_the_panel_may_anchor_a_bounded_popup_above_its_own_edge() {
    use crate::budget;
    use sumi_proto::window::admission::Component;
    let out = (1280, 800);
    let g = budget::initial(Component::Panel, out, (160, 30)).unwrap();
    let mut c = child(POPUP);
    c.x = 4;
    c.y = 0;
    let (_, menu) = attach(9, g, 1, &c, out).unwrap();
    assert_eq!((menu.content.x, menu.content.y + menu.content.h), (4, 770));
    c.role = DIALOG;
    assert!(attach(9, g, 1, &c, out).is_err());
    c.role = POPUP;
    c.width = 480;
    c.height = 300;
    assert!(attach(9, g, 1, &c, out).is_err());
    let tray = budget::initial(Component::Tray, out, (160, 30)).unwrap();
    assert!(attach(9, tray, 1, &child(POPUP), out).is_err());
}

fn child(role: u8) -> CreateChild {
    CreateChild {
        parent: 9,
        role,
        modal: false,
        x: 430,
        y: 70,
        width: 240,
        height: 160,
        title: "test".into(),
    }
}
#[test]
fn reservations_reject_forged_or_recursive_parents_and_stale_sequence() {
    let parent = Geometry::new((1024, 690), 480, 300).unwrap();
    let mut c = child(HELPER);
    assert!(attach(9, parent, 1, &c, (1024, 690)).is_ok());
    assert!(attach(9, parent, 0, &c, (1024, 690)).is_err());
    assert!(attach(9, parent, 65536, &c, (1024, 690)).is_err());
    assert!(attach(8, parent, 1, &c, (1024, 690)).is_err());
    let (id, inspector) = attach(9, parent, 2, &c, (1024, 690)).unwrap();
    assert_ne!(id, 9);
    assert_ne!(id, attach(9, parent, 1, &c, (1024, 690)).unwrap().0);
    c.parent = id;
    assert!(attach(id, inspector, 1, &c, (1024, 690)).is_err());
}
#[test]
fn popup_anchor_is_clipped_and_tooltip_does_not_take_keys() {
    let (mut d, l) = super::interaction::mapped();
    let mut req = child(TOOLTIP);
    req.x = u32::MAX;
    req.y = u32::MAX;
    let g = d.scene.unwrap().layers.top().unwrap().image.geometry;
    let (surface, geometry) = attach(9, g, 1, &req, (l.width, l.height)).unwrap();
    let r = geometry.outer();
    assert_eq!((r.x + r.w, r.y + r.h), (l.width, l.height));
    d.publish(
        &l,
        Image {
            surface,
            commit: 1,
            geometry,
        },
        "tip",
        vec![0; 240 * 160],
    )
    .unwrap();
    assert!(d.focused(9));
    assert!(d.visible(surface));
    d.remove_surface(9);
    assert!(d.store.is_empty());
    assert!(d.front().is_none());
}
#[test]
fn modal_dialog_blocks_its_own_parent_and_helper_can_yield_keys() {
    for (role, blocked) in [(DIALOG, true), (HELPER, false)] {
        let (mut d, l) = super::interaction::mapped();
        let mut req = child(role);
        req.modal = blocked;
        let g = d.scene.unwrap().layers.top().unwrap().image.geometry;
        let (surface, geometry) = attach(9, g, 1, &req, (l.width, l.height)).unwrap();
        d.publish(
            &l,
            Image {
                surface,
                commit: 1,
                geometry,
            },
            "aux",
            vec![0; 240 * 160],
        )
        .unwrap();
        settle(&mut d);
        assert!(d.focused(surface));
        assert!(d.activate_family(9, surface).is_err());
        assert!(d.activate_family(surface, 888).is_err());
        assert_eq!(d.activate_family(surface, 9).is_err(), blocked);
        if !blocked {
            d.activate_family(9, surface).unwrap();
        }
        d.input(
            &l,
            &batch(1, &[(REL, 1, 65), (sumi_proto::input::BUTTON, 1, 1)]),
        );
        assert_eq!(d.focused(9), !blocked);
        assert_eq!(
            d.scene
                .unwrap()
                .layers
                .iter()
                .next_back()
                .unwrap()
                .image
                .surface,
            surface
        );
    }
}

#[test]
fn hiding_and_removing_a_family_drops_both_surfaces_even_from_another_desktop() {
    let (mut d, l) = super::interaction::mapped();
    let g = d.scene.unwrap().layers.top().unwrap().image.geometry;
    let (surface, geometry) = attach(9, g, 1, &child(HELPER), (l.width, l.height)).unwrap();
    d.publish(
        &l,
        Image {
            surface,
            commit: 1,
            geometry,
        },
        "aux",
        vec![0; 240 * 160],
    )
    .unwrap();
    let mut b = batch(1, &[(sumi_proto::input::KEY, 0x1f, 1)]);
    b.input.events[0].mods = sumi_proto::screen::mods::SUPER | sumi_proto::screen::mods::SHIFT;
    d.input(&l, &b);
    assert_eq!(d.front(), None);
    assert!(!d.visible(surface) && !d.visible(9));
    assert_eq!(d.store.len(), 2);
    d.remove_surface(9);
    assert!(d.store.is_empty());
    d.set_desktops(1).unwrap();
    assert!(d.front().is_none());
}
#[test]
fn a_second_child_cannot_replace_the_first_or_a_foreign_window() {
    let (mut d, l) = super::interaction::mapped();
    let g = d.scene.unwrap().layers.top().unwrap().image.geometry;
    for seq in 1..=2 {
        let (surface, geometry) = attach(9, g, seq, &child(HELPER), (l.width, l.height)).unwrap();
        let result = d.publish(
            &l,
            Image {
                surface,
                commit: 1,
                geometry,
            },
            "aux",
            vec![0; 240 * 160],
        );
        if seq == 1 {
            assert!(result.is_ok());
        } else {
            assert_eq!(result, Err(BAD_MESSAGE));
        }
    }
    assert_eq!(d.store.len(), 2);
}

#[test]
fn masked_pixels_still_draw_and_only_inside_clipped_regions_hit() {
    use crate::state::Hit;
    let mut g = Geometry::new((1024, 690), 480, 300).unwrap();
    let mut q = SetShape {
        bare: true,
        whole: false,
        regions: vec![sumi_proto::screen::Rect {
            x: 20,
            y: 10,
            w: 900,
            h: 30,
        }],
    };
    g.shape(&q, (1024, 690)).unwrap();
    assert_eq!(g.hit(110, 123), Hit::Content);
    assert_eq!(g.pick(110, 123, false), Hit::Desk);
    assert_eq!(g.pick(110, 123, true), Hit::Content);
    assert_eq!(g.pick(120, 118, false), Hit::Content);
    assert_eq!(g.pick(120, 148, false), Hit::Desk);
    assert_eq!(g.pick(581, 118, false), Hit::Desk);
    q.regions.clear();
    g.shape(&q, (1024, 690)).unwrap();
    assert_eq!(g.pick(120, 118, false), Hit::Desk);
}

#[test]
fn keyboard_menu_is_drawn_by_server_and_detach_is_distinct_from_close() {
    use sumi_proto::{input::KEY, screen::mods};
    let (mut d, l) = super::interaction::mapped();
    let mut px = vec![0; (l.stride * l.height) as usize];
    let f = d.paint(&l, &mut px).unwrap().unwrap();
    ack(&mut d, f, true);
    let base = px.clone();
    for (key, detach) in [(6, false), (0x1b, true)] {
        let mut b = batch(1, &[(KEY, 0x29, 1), (KEY, 0x29, 0)]);
        b.input.events[0].mods = mods::SUPER;
        assert!(d.input(&l, &b).is_empty());
        let f = d.paint(&l, &mut px).unwrap().unwrap();
        ack(&mut d, f, true);
        assert_ne!(px, base);
        let actions: Vec<_> = d
            .input(&l, &batch(1, &[(KEY, key, 1), (KEY, key, 0)]))
            .into_iter()
            .flat_map(|(_, r)| r.actions)
            .collect();
        assert_eq!(actions.len(), 1);
        assert!(if detach {
            matches!(actions[0], Action::Dismiss)
        } else {
            matches!(actions[0], Action::Close)
        });
        let f = d.paint(&l, &mut px).unwrap().unwrap();
        ack(&mut d, f, true);
        assert_eq!(px, base);
    }
}
#[test]
fn shaped_window_passes_content_press_to_lower_layer_without_using_alpha() {
    let (mut d, l) = super::interaction::mapped();
    let mut geometry = d.scene.unwrap().layers.top().unwrap().image.geometry;
    geometry
        .shape(
            &SetShape {
                bare: true,
                whole: false,
                regions: vec![],
            },
            (l.width, l.height),
        )
        .unwrap();
    d.publish(
        &l,
        Image {
            surface: 11,
            commit: 1,
            geometry,
        },
        "shape",
        vec![0; 480 * 300],
    )
    .unwrap();
    d.input(
        &l,
        &batch(1, &[(REL, 1, 80), (sumi_proto::input::BUTTON, 1, 1)]),
    );
    assert!(d.focused(9));
}

#[test]
fn three_roots_of_one_owner_survive_independent_close_and_reclaim_on_loss() {
    use crate::{
        budget::{Copies, Limits},
        observe::{Grants, Owner},
    };
    use sumi_proto::window::{
        admission::{Binding, Component},
        desktop::{GEOMETRY, IDENTITY, INSPECT},
    };
    let limits = Limits::desktop();
    let pool = Copies::new(limits);
    let mut d = Desk::default();
    let l = AttachedDesktop {
        width: 1024,
        height: 690,
        stride: 1024,
        ..layout()
    };
    d.state(state(1, true)).unwrap();
    let owner = Owner {
        app: 7,
        pid: 19,
        uid: 3,
    };
    let mut live = Vec::new();
    let fields = GEOMETRY | IDENTITY | INSPECT;
    let grants = Grants {
        fields,
        ..Default::default()
    };
    for first in [1, 4] {
        for offset in 0..3 {
            let surface = first + offset;
            let b = Binding {
                launch: surface,
                generation: 1,
                uid: owner.uid,
                app: owner.app,
                pid: owner.pid,
            };
            limits.admit(live.len()).unwrap();
            limits.bind(live.iter().copied(), b, false).unwrap();
            live.push((b, false, false));
            d.owners.insert(surface, owner);
            let mut geometry = Geometry::new((l.width, l.height), 320, 200).unwrap();
            geometry.content.x += 220 * offset as u32;
            d.publish(
                &l,
                Image {
                    surface,
                    commit: 1,
                    geometry,
                },
                "Root",
                vec![0; 320 * 200],
            )
            .unwrap();
        }
        settle(&mut d);
        let rows = d.enumerate(grants, fields);
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r.visible
            && r.app == Some(owner.app)
            && r.process == Some((owner.pid, owner.uid))));
        assert!(d.raise(first) && d.focused(first));
        let root = first + 1;
        let mut request = child(HELPER);
        request.parent = root;
        let geometry = d
            .scene
            .unwrap()
            .layers
            .iter()
            .find(|l| l.image.surface == root)
            .unwrap()
            .image
            .geometry;
        let (surface, geometry) = attach(root, geometry, 1, &request, (l.width, l.height)).unwrap();
        let helper = pool.transient().unwrap();
        d.publish(
            &l,
            Image {
                surface,
                commit: 1,
                geometry,
            },
            "Helper",
            vec![0; 240 * 160],
        )
        .unwrap();
        assert_eq!(d.enumerate(grants, fields).len(), 3);
        let pressure: Vec<_> = (1..limits.transients)
            .map(|_| pool.transient().unwrap())
            .collect();
        assert!(matches!(pool.transient(), Err(sumi_proto::NO_SPACE)));
        limits
            .component(std::iter::repeat_n(None, limits.roots), Component::Panel)
            .unwrap();
        let (closed, _, _) = live.swap_remove(1);
        assert_eq!(closed.launch, root);
        d.remove_surface(closed.launch);
        drop(helper);
        assert!(pool.transient().is_ok());
        assert_eq!(d.retained_pixels(root), 0);
        assert_eq!(d.retained_pixels(surface), 0);
        for id in [first, first + 2] {
            assert_eq!(d.retained_pixels(id), 320 * 200);
            assert!(d.raise(id) && d.focused(id));
        }
        // The broker closes all remaining family leases on process exit.
        for (binding, _, _) in live.drain(..) {
            d.remove_surface(binding.launch);
        }
        drop(pressure);
        assert!(d.store.is_empty() && d.owners.is_empty());
        assert!(d.enumerate(grants, fields).is_empty());
        assert!(d.front().is_none());
    }
}

#[test]
fn full_dialog_pool_preserves_panel_popup_and_reopens_a_released_slot() {
    use crate::budget::{Copies, Limits, initial};
    use sumi_proto::window::admission::Component;
    let limits = Limits::desktop();
    let pool = Copies::new(limits);
    let mut d = Desk::default();
    let l = AttachedDesktop {
        width: 1024,
        height: 690,
        stride: 1024,
        ..layout()
    };
    let screen = (l.width, l.height);
    d.state(state(1, true)).unwrap();
    let map = |desk: &mut Desk, surface, geometry: Geometry| {
        let c = geometry.content;
        desk.publish(
            &l,
            Image {
                surface,
                commit: 1,
                geometry,
            },
            "test",
            vec![0; (c.w * c.h) as usize],
        )
        .unwrap();
        settle(desk);
    };
    let g = Geometry::new(screen, 320, 200).unwrap();
    let root = |id, occupied| Parent {
        id,
        geometry: g,
        occupied,
        panel: false,
    };
    let mut dialogs = vec![];
    for id in 1..=limits.roots as u64 {
        limits.admit(dialogs.len()).unwrap();
        map(&mut d, id, g);
        let req = CreateChild {
            parent: id,
            modal: true,
            ..child(DIALOG)
        };
        let (surface, geometry, credit) = root(id, false).reserve(&pool, 1, &req, screen).unwrap();
        map(&mut d, surface, geometry);
        dialogs.push((surface, credit.unwrap()));
    }
    let id = limits.roots as u64;
    let req = CreateChild {
        parent: id,
        ..child(POPUP)
    };
    assert!(matches!(
        root(id, true).reserve(&pool, 2, &req, screen),
        Err(sumi_proto::BUSY)
    ));
    assert!(d.focused(dialogs.last().unwrap().0));
    assert!(matches!(d.grab, Grab::None));
    assert!(matches!(pool.transient(), Err(sumi_proto::NO_SPACE)));

    // The compositor menu needs no extra child, even over a modal dialog.
    let dialog = dialogs.last().unwrap().0;
    let mut open = batch(1, &[(KEY, 0x29, 1), (KEY, 0x29, 0)]);
    open.input.events[0].mods = sumi_proto::screen::mods::SUPER;
    assert!(d.input(&l, &open).is_empty());
    let close = d.input(&l, &batch(1, &[(KEY, 6, 1), (KEY, 6, 0)]));
    assert_eq!(close.len(), 1);
    assert_eq!(close[0].0, dialog);
    assert!(matches!(close[0].1.actions.as_slice(), [Action::Close]));

    let release = [(BUTTON, 1, 0), (KEY, 6, 0)];
    let c = d
        .scene
        .unwrap()
        .layers
        .top()
        .unwrap()
        .image
        .geometry
        .content;
    d.input(
        &l,
        &batch(
            1,
            &[
                (REL, 0, -2000),
                (REL, 1, -2000),
                (REL, 0, c.x as i32 + 8),
                (REL, 1, c.y as i32 + 8),
            ],
        ),
    );
    for enabled in [true, false] {
        let epoch = open.epoch;
        d.input(&l, &batch(epoch, &[(BUTTON, 1, 1)]));
        assert!(matches!(d.grab, Grab::Client(_)));
        d.input(&l, &open);
        assert!(matches!(d.grab, Grab::None));
        assert_eq!(d.scene.unwrap().menu.unwrap().id, dialog);
        assert!(matches!(pool.transient(), Err(sumi_proto::NO_SPACE)));
        // A fresh epoch can replace the active seat directly or disable
        // delivery until the desktop is restored.
        d.state(state(epoch + 1, enabled)).unwrap();
        assert!(!d.menu_open());
        assert!(matches!(d.grab, Grab::None));
        assert!(d.input(&l, &batch(epoch, &[(KEY, 6, 1)])).is_empty());
        if !enabled {
            assert!(d.input(&l, &batch(epoch + 1, &[(KEY, 6, 1)])).is_empty());
            d.state(state(epoch + 2, true)).unwrap();
        }
        open.epoch = d.current.as_ref().unwrap().epoch;
        assert!(
            d.input(&l, &batch(open.epoch, &release))
                .iter()
                .all(|(_, r)| r.actions.is_empty())
        );
        assert!(d.focused(dialog));
    }

    let panel = initial(Component::Panel, screen, (160, 30)).unwrap();
    map(&mut d, 9, panel);
    let menu = CreateChild {
        y: 0,
        ..child(POPUP)
    };
    let (popup, geometry, credit) = Parent {
        id: 9,
        geometry: panel,
        occupied: false,
        panel: true,
    }
    .reserve(&pool, 1, &menu, screen)
    .unwrap();
    assert!(credit.is_none());
    map(&mut d, popup, geometry);
    assert_eq!(d.store.len(), 2 * limits.roots + 2);
    assert!(d.focused(popup));
    let c = geometry.content;
    d.input(
        &l,
        &batch(
            open.epoch,
            &[
                (REL, 0, -2000),
                (REL, 1, -2000),
                (REL, 0, c.x as i32 + 5),
                (REL, 1, c.y as i32 + 5),
                (sumi_proto::input::BUTTON, 1, 1),
            ],
        ),
    );
    assert!(matches!(d.grab, Grab::Client(_)));
    d.remove_surface(9);
    assert!(matches!(d.grab, Grab::None));
    assert_eq!(d.retained_pixels(popup), 0);

    let (old, lease) = dialogs.pop().unwrap();
    d.remove_surface(old);
    // The client still owns the credit until its endpoint is retired.
    assert!(matches!(
        root(id, false).reserve(&pool, 2, &req, screen),
        Err(sumi_proto::NO_SPACE)
    ));
    drop(lease);
    let (new, geometry, credit) = root(id, false).reserve(&pool, 2, &req, screen).unwrap();
    assert_ne!(old, new);
    map(&mut d, new, geometry);
    assert!(d.focused(new));
    assert!(matches!(pool.transient(), Err(sumi_proto::NO_SPACE)));
    for id in 1..=limits.roots as u64 {
        d.remove_surface(id);
    }
    drop((dialogs, credit));
    assert!(d.store.is_empty() && d.front().is_none());
    let _all: Vec<_> = (0..limits.transients)
        .map(|_| pool.transient().unwrap())
        .collect();
}

#[test]
fn popup_outside_press_and_parent_loss_never_pass_a_release_to_a_survivor() {
    for outside in [true, false] {
        let (mut d, l) = super::interaction::mapped();
        let g = d.scene.unwrap().layers.top().unwrap().image.geometry;
        let mut map = |surface, geometry: Geometry| {
            let c = geometry.content;
            d.publish(
                &l,
                Image {
                    surface,
                    commit: 1,
                    geometry,
                },
                "popup test",
                vec![0; (c.w * c.h) as usize],
            )
            .unwrap();
            settle(&mut d);
        };
        map(10, g);
        let req = CreateChild {
            parent: 10,
            x: 0,
            y: 0,
            ..child(POPUP)
        };
        let (popup, geometry) = attach(10, g, 1, &req, (l.width, l.height)).unwrap();
        map(popup, geometry);
        let c = g.content;
        let x = if outside { c.w - 8 } else { 8 };
        d.input(
            &l,
            &batch(
                1,
                &[
                    (REL, 0, -2000),
                    (REL, 1, -2000),
                    (REL, 0, (c.x + x) as i32),
                    (REL, 1, (c.y + 8) as i32),
                ],
            ),
        );
        let press = batch(1, &[(BUTTON, 1, 1)]);
        let routes = d.input(&l, &press);
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].0, popup);
        if outside {
            assert!(matches!(routes[0].1.actions.as_slice(), [Action::Dismiss]));
            assert!(matches!(d.grab, Grab::None));
            d.remove_surface(popup);
        } else {
            assert!(matches!(routes[0].1.actions.as_slice(), [Action::Input(_)]));
            assert!(matches!(d.grab, Grab::Client(_)));
            d.remove_surface(10);
        }
        let survivor = if outside { 10 } else { 9 };
        assert_eq!(d.retained_pixels(popup), 0);
        assert!(d.focused(survivor));
        assert!(matches!(d.grab, Grab::None));
        let up = batch(1, &[(BUTTON, 1, 0)]);
        assert!(d.input(&l, &up).iter().all(|(_, r)| r.actions.is_empty()));
        let fresh = d.input(&l, &press);
        assert_eq!(fresh[0].0, survivor);
        assert!(matches!(fresh[0].1.actions.as_slice(), [Action::Input(_)]));
        d.input(&l, &up);
        assert!(matches!(d.grab, Grab::None));
    }
}
