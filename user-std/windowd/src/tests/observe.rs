use crate::observe::*;
use crate::tests::interaction::mapped;
use sumi_proto::window::desktop::*;
#[test]
fn panel_menu_takes_keys_but_never_becomes_an_observed_application() {
    use sumi_proto::window::{CreateChild, POPUP, admission::Component};
    let (mut d, l) = super::interaction::map_with_policy(true);
    let mut o = observer();
    o.grants.operations = 1 << SWITCH;
    o.query(&d, 1, &sub()).unwrap();
    let out = (l.width, l.height);
    let g = crate::budget::initial(Component::Panel, out, (160, 30)).unwrap();
    let (id, child) = crate::family::attach(
        10,
        g,
        1,
        &CreateChild {
            parent: 10,
            role: POPUP,
            modal: false,
            x: 4,
            y: 0,
            width: 240,
            height: 160,
            title: "Sumi".into(),
        },
        out,
    )
    .unwrap();
    for (surface, geometry) in [(10, g), (id, child)] {
        let r = geometry.content;
        d.publish(
            &l,
            crate::state::Image {
                surface,
                geometry,
                commit: 1,
            },
            "shell",
            vec![0; (r.w * r.h) as usize],
        )
        .unwrap();
    }
    super::settle(&mut d);
    assert!(d.focused(id));
    assert_eq!(o.workspace(&d, 1, true).unwrap().active, 9);
    d.remove_surface(10);
    assert!(d.focused(9));
    assert!(!d.store.contains_key(&id));
}
#[test]
fn subscriptions_disclose_active_root_only_with_unrestricted_switch_authority() {
    let (mut d, l) = super::interaction::map_with_policy(true);
    let mut o = observer();
    o.query(&d, 1, &sub()).unwrap();
    assert_eq!(o.workspace(&d, 1, true), None);
    o.grants.operations = 1 << SWITCH;
    o.grants.target = Some(9);
    assert_eq!(o.workspace(&d, 1, true), None);
    o.grants.target = None;
    assert_eq!(o.workspace(&d, 1, false), None);
    let w = o.workspace(&d, 1, true).unwrap();
    assert_eq!((w.active, w.desktop, w.count), (9, 1, 4));
    assert_eq!(o.workspace(&d, 1, true), None);
    d.manage(
        &l,
        o.grants,
        1,
        &Manage {
            generation: 1,
            operation: SWITCH,
            value: 2,
            target: 0,
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        },
    )
    .unwrap();
    let w = o.workspace(&d, 1, true).unwrap();
    assert_eq!((w.active, w.desktop, w.count), (0, 2, 4));
    o.query(
        &d,
        1,
        &Observe {
            query: UNSUBSCRIBE,
            ..sub()
        },
    )
    .unwrap();
    d.set_desktops(3).unwrap();
    assert_eq!(o.workspace(&d, 1, true), None);
}
fn observer() -> Observer {
    let mut o = Observer::default();
    o.grants.fields = GEOMETRY;
    o
}
fn sub() -> Observe {
    Observe {
        generation: 1,
        query: SUBSCRIBE,
        fields: GEOMETRY,
        x: 0,
        y: 0,
    }
}
#[test]
fn separate_pick_permission_and_overlay_revocation_keep_geometry_live() {
    let (mut d, _) = mapped();
    let mut o = observer();
    o.grants.roles = 1 << OVERLAY;
    o.query(&d, 1, &sub()).unwrap();
    assert!(
        o.check(
            1,
            &Observe {
                query: PICK,
                ..sub()
            }
        )
        .is_err()
    );
    o.revoke(Grants {
        fields: GEOMETRY,
        ..Default::default()
    });
    d.remove_surface(9);
    assert_eq!(o.changes(&d, 1, true).unwrap().unwrap().reason, UPDATE);
}
#[test]
fn picking_eats_one_click_abort_and_owner_loss_remove_the_cursor() {
    use sumi_proto::input::{BUTTON, KEY};
    let (mut d, l) = mapped();
    d.start_pick(27, GEOMETRY).unwrap();
    assert!(d.start_pick(30, GEOMETRY).is_err());
    let out = d.input(&l, &super::batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]));
    assert!(out.iter().all(|(_, r)| r.actions.is_empty()));
    assert_eq!(d.controls.answers.remove(&27), Some((GEOMETRY, Some(9))));
    d.start_pick(27, GEOMETRY).unwrap();
    assert!(d.cancel_pick(30).is_err());
    d.input(&l, &super::batch(1, &[(KEY, 0x29, 1), (KEY, 0x29, 0)]));
    assert_eq!(d.controls.answers.remove(&27), Some((GEOMETRY, None)));
    d.start_pick(27, GEOMETRY).unwrap();
    d.remove_surface(27);
    assert!(!d.scene.unwrap().picking);
    assert!(d.controls.answers.is_empty());
}
#[test]
fn global_binding_emits_an_action_once_and_never_steals_fullscreen() {
    use sumi_proto::{input::KEY, screen::mods};
    let (mut d, l) = mapped();
    let mods = mods::SUPER | mods::SHIFT;
    let mut q = Hotkey {
        generation: 1,
        key: 9,
        mods,
        action: 101,
    };
    let mut g = Grants {
        hotkey: Some((9, mods)),
        ..Default::default()
    };
    assert!(d.bind_key(19, g, &q).is_err());
    q.key = 23;
    assert!(d.bind_key(19, g, &q).is_err());
    g.hotkey = Some((23, mods));
    d.bind_key(19, g, &q).unwrap();
    assert!(d.bind_key(20, g, &q).is_err());
    let mut b = super::batch(1, &[(KEY, 23, 1), (KEY, 23, 2), (KEY, 23, 0)]);
    for e in &mut b.input.events {
        e.mods = mods;
    }
    let out = d.input(&l, &b);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0, 19);
    assert!(matches!(
        out[0].1.actions.as_slice(),
        [crate::Action::Shortcut(101)]
    ));
    d.remove_surface(19);
    d.bind_key(20, g, &q).unwrap();
}
#[test]
fn scope_intersection_never_widens_or_substitutes() {
    let mut g = Grants {
        fields: FIELDS,
        operations: 1 << SET_RECT,
        roles: 1 << OVERLAY,
        pick: false,
        target: Some(9),
        hotkey: Some((23, 9)),
        sheet: false,
    };
    assert!(g.operation(SET_RECT, 9) && g.role(OVERLAY));
    assert!(!g.operation(SET_RECT, 10) && !g.operation(CLOSE, 9));
    g.restrict(Grants {
        fields: GEOMETRY,
        operations: u16::MAX,
        ..Default::default()
    });
    assert!(!g.role(OVERLAY) && g.hotkey.is_none());
    assert!(g.operation(SET_RECT, 9) && !g.operation(CLOSE, 9));
    g.restrict(Grants {
        fields: GEOMETRY,
        operations: u16::MAX,
        target: Some(11),
        ..Default::default()
    });
    assert_eq!((g.operations, g.fields), (0, 0));
}
#[test]
fn filtered_revisions_do_not_reveal_title_or_pid_changes() {
    let (mut d, _) = mapped();
    let mut o = observer();
    d.owners.insert(
        9,
        Owner {
            app: 2,
            pid: 3,
            uid: 4,
        },
    );
    assert!(o.query(&d, 2, &sub()).is_err());
    for field in [IDENTITY, TITLES, INSPECT] {
        assert!(
            o.query(
                &d,
                1,
                &Observe {
                    fields: GEOMETRY | field,
                    ..sub()
                }
            )
            .is_err()
        )
    }
    let event = o.query(&d, 1, &sub()).unwrap().unwrap();
    assert_eq!(event.items[0].fields(), GEOMETRY);
    d.store.get_mut(&9).unwrap().title = "Private".into();
    d.owners.get_mut(&9).unwrap().pid = 99;
    assert_eq!(o.changes(&d, 1, true), Ok(None));
    let all = d.enumerate(
        Grants {
            fields: FIELDS,
            ..Default::default()
        },
        FIELDS,
    );
    assert_eq!(all[0].process, Some((99, 4)));
    assert_eq!(all[0].title.as_deref(), Some("Private"));
    assert_eq!(all[0].app, Some(2));
    d.remove_surface(9);
    assert_eq!(o.changes(&d, 1, true).unwrap().unwrap().revision, 2);
}
#[test]
fn overflow_requires_a_new_snapshot_and_pick_obeys_current_grants() {
    let (mut d, _) = mapped();
    let mut o = observer();
    o.grants.pick = true;
    o.query(&d, 1, &sub()).unwrap();
    let id = d.window_at(143, 140);
    assert_eq!(id, Some(9));
    let p = o.pick(&d, 1, FIELDS, id).unwrap();
    assert_eq!(p.reason, PICKED);
    assert_eq!(p.items[0].fields(), GEOMETRY);
    d.remove_surface(9);
    assert!(o.changes(&d, 1, false).unwrap().is_none());
    assert_eq!(o.changes(&d, 1, true).unwrap().unwrap().reason, RESYNC);
    assert_eq!(o.changes(&d, 1, true), Ok(None));
    assert_eq!(o.pick(&d, 1, FIELDS, id).unwrap().reason, CANCELLED);
    o.query(&d, 1, &sub()).unwrap();
    o.revoke(Grants::default());
    assert_eq!(o.changes(&d, 1, true).unwrap().unwrap().reason, RESYNC);
    assert!(o.query(&d, 1, &sub()).is_err());
}

#[test]
fn queued_pick_cancels_when_only_pick_authority_is_revoked() {
    use sumi_proto::input::BUTTON;
    let (mut d, l) = mapped();
    let mut o = observer();
    o.grants.pick = true;
    o.check(
        1,
        &Observe {
            query: PICK,
            ..sub()
        },
    )
    .unwrap();
    d.start_pick(27, GEOMETRY).unwrap();
    d.input(&l, &super::batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]));
    o.revoke(Grants {
        fields: GEOMETRY,
        ..Default::default()
    });
    let (fields, id) = d.controls.answers.remove(&27).unwrap();
    assert_eq!(id, Some(9));
    let answer = o.pick(&d, 1, fields, id).unwrap();
    assert_eq!(answer.reason, CANCELLED);
    assert!(answer.items.is_empty());
    assert_eq!(o.query(&d, 1, &sub()).unwrap().unwrap().items[0].id, 9);
}

#[test]
fn picked_process_uses_the_admitted_owner_even_when_titles_match() {
    use sumi_proto::{Stamp, input::BUTTON, window::admission::Binding};
    let (mut d, l) = mapped();
    let binding = Binding {
        generation: l.generation,
        launch: 42,
        pid: (1 << 32) + 77,
        app: 12,
        uid: 3,
    };
    let sender = Stamp {
        pid: binding.pid,
        app: binding.app,
        uid: binding.uid,
        ..Default::default()
    };
    assert!(binding.matches(&sender));
    assert!(!binding.matches(&Stamp { app: 13, ..sender }));
    assert!(!binding.matches(&Stamp { pid: 77, ..sender }));
    assert!(!binding.matches(&Stamp { uid: 4, ..sender }));
    d.owners.insert(
        9,
        Owner {
            app: binding.app,
            pid: binding.pid,
            uid: binding.uid,
        },
    );
    let mut image = d.scene.unwrap().layers.top().unwrap().image;
    image.surface = 10;
    image.geometry.content.x += 400;
    d.publish(&l, image, "Window", vec![0; 480 * 300]).unwrap();
    d.owners.insert(
        10,
        Owner {
            app: 13,
            pid: 77,
            uid: 4,
        },
    );
    super::settle(&mut d);
    assert!(d.focused(10));
    let scene = d.scene.as_mut().unwrap();
    scene.x = 143;
    scene.y = 140;
    let mut o = observer();
    o.grants.fields = FIELDS;
    o.grants.pick = true;
    o.check(
        1,
        &Observe {
            query: PICK,
            fields: FIELDS,
            ..sub()
        },
    )
    .unwrap();
    d.start_pick(27, FIELDS).unwrap();
    d.input(&l, &super::batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]));
    let (fields, id) = d.controls.answers.remove(&27).unwrap();
    let answer = o.pick(&d, 1, fields, id).unwrap();
    assert_eq!(answer.reason, PICKED);
    assert_eq!(answer.items.len(), 1);
    let item = &answer.items[0];
    assert_eq!(item.id, 9);
    assert_eq!(item.app, Some(sender.app));
    assert_eq!(item.process, Some((sender.pid, sender.uid)));
}
