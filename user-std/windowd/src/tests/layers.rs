use super::*;
use crate::{
    layers::over,
    state::{Geometry, Image},
};
use sumi_proto::screen::Rect;

#[test]
fn premultiplied_blending_clamps_bad_sources_and_preserves_format() {
    for shifts in [[0, 8, 16], [16, 8, 0], [24, 0, 8]] {
        let f = sumi_blit::Format {
            red_shift: shifts[0],
            green_shift: shifts[1],
            blue_shift: shifts[2],
        };
        for a in 0..=255u32 {
            let blend =
                |s: u32, d: u32| (s.min(a) as f64 + (d * (255 - a)) as f64 / 255.0).round() as u8;
            assert_eq!(
                over(f, a << 24 | 0x7f04ff, f.pixel(5, 238, 1)),
                f.pixel(blend(127, 5), blend(4, 238), blend(255, 1))
            );
        }
    }
}
fn screen93() -> AttachedDesktop {
    AttachedDesktop {
        width: 390,
        height: 234,
        stride: 403,
        ..layout()
    }
}
fn layer(surface: u64, commit: u64, x: u32, y: u32) -> Image {
    Image {
        surface,
        commit,
        geometry: Geometry {
            mode: 1,
            bare: false,
            role: 0,
            launcher: false,
            policy: false,
            relative: None,
            mask: Default::default(),
            content: Rect {
                x: 4 + x,
                y: 28 + y,
                w: 160,
                h: 100,
            },
        },
    }
}
#[test]
fn inserting_and_removing_a_lower_layer_spares_the_unchanged_front() {
    let l = screen93();
    let mut d = Desk::default();
    d.state(state(1, true)).unwrap();
    let left = layer(1, 1, 0, 0);
    let right = layer(2, 1, 210, 0);
    d.publish(&l, left, "Left", vec![0x010203; 16000]).unwrap();
    d.publish(&l, right, "Right", vec![0x506070; 16000])
        .unwrap();
    let both = d.scene.unwrap().settled();
    let mut pixels = vec![0; 403 * 234];
    let f = d.paint(&l, &mut pixels).unwrap().unwrap();
    ack(&mut d, f, true);
    d.remove_surface(1);
    let right_only = d.scene.unwrap();
    let f = d.paint(&l, &mut pixels).unwrap().unwrap();
    assert_eq!(f.damage.rects, [left.geometry.outer()]);
    assert_eq!(pixels[60 * 403 + 43], 0x8f8e89);
    assert_eq!(pixels[60 * 403 + 253], 0x506070);
    let reverse = damage::between(&l, Some(right_only), both);
    assert_eq!(reverse.rects, [left.geometry.outer()]);
    // The aligned peer still needs title damage on a focus change.
    let blurred = Scene {
        focused: false,
        ..right_only
    };
    let focus = damage::between(&l, Some(both), blurred);
    assert!(focus.rects.contains(&right.geometry.outer()));
}

#[test]
fn appearance_changes_wait_for_the_previous_lease_and_keep_custom_pixels() {
    let l = screen93();
    let mut d = Desk::default();
    let mut a = sumi_gfx::appearance::Appearance::new(72);
    d.state(state(1, true)).unwrap();
    let mut pixels = vec![0; 403 * 234];
    d.publish(&l, layer(1, 1, 0, 0), "Sumi", vec![0x102030; 16000])
        .unwrap();
    let f = d.paint(&l, &mut pixels).unwrap().unwrap();
    let frozen = pixels.clone();
    a.update(72, 2, "font=18").unwrap();
    assert!(!d.appearance(&l, 2, &a.snapshot()));
    assert!(d.appearance(&l, 72, &a.snapshot()));
    assert!(!d.appearance(&l, 72, &a.snapshot()));
    assert!(d.paint(&l, &mut pixels).unwrap().is_none());
    assert_eq!(pixels, frozen);
    ack(&mut d, f, true);
    let next = d.paint(&l, &mut pixels).unwrap().unwrap();
    assert_ne!(pixels, frozen);
    assert_eq!(pixels[50 * 403 + 64], 0x102030);
    d.retain_appearance(&l, Some(72));
    assert_eq!(d.appearance, Some((72, 2)));
    ack(&mut d, next, true);
    assert!(d.paint(&l, &mut pixels).unwrap().is_none());
    d.retain_appearance(&l, None);
    assert!(d.appearance.is_none());
    assert_eq!(
        d.scene.as_ref().unwrap().theme,
        sumi_gfx::appearance::Theme::SYSTEM
    );
    assert!(d.appearance(
        &l,
        73,
        &sumi_gfx::appearance::Appearance::new(73).snapshot()
    ));
}
#[test]
fn cover_and_uncover_do_not_lose_content_or_touch_the_frozen_copy() {
    let l = screen93();
    let mut d = Desk::default();
    d.state(state(1, true)).unwrap();
    let mut pixels = vec![0; 403 * 234];
    d.publish(&l, layer(1, 1, 0, 0), "back", vec![0x102030; 16000])
        .unwrap();
    let f = d.paint(&l, &mut pixels).unwrap().unwrap();
    d.publish(&l, layer(2, 1, 0, 0), "front", vec![0x887755; 16000])
        .unwrap();
    assert!(!d.visible(1));
    assert!(d.paint(&l, &mut pixels).unwrap().is_none());
    assert_eq!(pixels[50 * 403 + 64], 0x102030);
    ack(&mut d, f, true);
    let f = d.paint(&l, &mut pixels).unwrap().unwrap();
    assert_eq!(pixels[50 * 403 + 64], 0x887755);
    ack(&mut d, f, true);
    d.publish_format(
        &l,
        layer(2, 2, 0, 0),
        "front",
        vec![0x80402010; 16000],
        true,
    )
    .unwrap();
    assert!(d.visible(1));
    let f = d.paint(&l, &mut pixels).unwrap().unwrap();
    assert_eq!(pixels[50 * 403 + 64], 0x483028);
    ack(&mut d, f, true);
    d.remove_surface(2);
    d.paint(&l, &mut pixels).unwrap().unwrap();
    assert_eq!(pixels[50 * 403 + 64], 0x102030);
}
#[test]
fn seeded_stacking_damage_matches_full_with_padding() {
    let l = screen93();
    let mut d = Desk::default();
    d.state(state(1, true)).unwrap();
    let mut pixels = vec![0xdeadbeef; 403 * 234];
    let mut seed = 0x9b4432u32;
    for tick in 1..=240 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let id = u64::from(seed % 4 + 1);
        match (seed >> 6) % 6 {
            0 => d.remove_surface(id),
            1 => {
                d.raise(id);
            }
            2 => {
                d.input(
                    &l,
                    &batch(
                        1,
                        &[
                            (REL, 0, (seed % 69) as i32 - 34),
                            (REL, 1, ((seed >> 8) % 51) as i32 - 25),
                        ],
                    ),
                );
            }
            _ => {
                let image = layer(id, tick, (seed >> 4) % 220, (seed >> 16) % 102);
                d.apply_shape(id, image.geometry);
                d.publish_format(&l, image, "Test", vec![seed; 16000], seed & 0x800 != 0)
                    .unwrap();
            }
        }
        if let Some(frame) = d.paint(&l, &mut pixels).unwrap() {
            ack(&mut d, frame, true);
        }
        let mut reference = vec![0xdeadbeef; pixels.len()];
        d.scene.unwrap().draw::<false>(
            &l,
            &mut reference,
            Rect {
                x: 0,
                y: 0,
                w: l.width,
                h: l.height,
            },
            &d.store,
            #[cfg(feature = "desktop-tests")]
            &[],
        );
        assert!(pixels == reference, "tick {tick}");
    }
}

#[test]
fn adjacent_opaque_windows_can_cover_a_client_together() {
    let l = screen93();
    let mut d = Desk::default();
    d.state(state(1, true)).unwrap();
    let mut paint = |id, x| {
        d.publish(&l, layer(id, 1, x, 0), "opaque", vec![0; 16000])
            .unwrap()
    };
    paint(1, 82);
    paint(2, 0);
    paint(3, 168);
    assert!(!d.visible(1));
    d.apply_shape(3, layer(3, 2, 169, 0).geometry);
    d.publish(&l, layer(3, 2, 169, 0), "slit", vec![0; 16000])
        .unwrap();
    assert!(d.visible(1));
}
#[test]
fn full_stack_refuses_only_new_layers_and_reuses_freed_slots() {
    let l = screen93();
    let mut d = Desk::default();
    d.state(state(1, true)).unwrap();
    for id in 1..=crate::layers::CAPACITY as u64 {
        d.publish(&l, layer(id, 1, id as u32, 0), "ok", vec![0; 16000])
            .unwrap();
    }
    let old = d.scene.unwrap();
    assert_eq!(
        d.publish(&l, layer(99, 1, 1, 0), "excess", vec![0; 16000]),
        Err(sumi_proto::NO_SPACE)
    );
    assert_eq!(Some(old), d.scene);
    assert_eq!(d.store.len(), crate::layers::CAPACITY);
    d.publish(&l, layer(1, 2, 0, 0), "refresh", vec![0; 16000])
        .unwrap();
    d.remove_surface(1);
    d.publish(&l, layer(99, 1, 1, 0), "new", vec![0; 16000])
        .unwrap();
    settle(&mut d);
    assert_eq!(d.front(), Some(99));
}
