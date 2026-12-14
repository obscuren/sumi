use super::*;
use crate::{
    family::*,
    state::{Geometry, Image},
};
use sumi_proto::window::*;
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
        assert!(d.focused(surface));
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
