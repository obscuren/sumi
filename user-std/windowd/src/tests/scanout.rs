use super::*;

#[test]
fn recycled_submission_numbers_do_not_let_old_leases_affect_a_rebind() {
    let l = screen();
    let mut d = Desk::with_pool(l.generation, 2).unwrap();
    d.state(state(5, true)).unwrap();
    let mut px = vec![0; 160 * 91];
    let f = d.paint(&l, &mut px).unwrap().unwrap();
    let id = d.frames.lookup(f.submission).unwrap();
    for bad in [
        Frame {
            generation: id.generation + 1,
            ..id
        },
        Frame {
            epoch: id.epoch - 1,
            ..id
        },
        Frame { slot: 1, ..id },
        Frame {
            submission: id.submission + 1,
            ..id
        },
    ] {
        assert!(d.release(bad).is_err());
        assert!(d.outcome(bad, true).is_err());
        assert!(!d.empty_presented());
        assert_eq!(d.next_slot(), Some(1));
    }
    assert!(d.outcome(id, true).unwrap());
    assert!(!d.empty_presented());
    assert!(d.outcome(id, false).is_err());
    d.release(id).unwrap();
    assert!(d.empty_presented());
}

#[test]
fn newly_mapped_clients_wait_for_their_first_success_while_motion_continues() {
    use crate::interaction::Action;
    use crate::state::{Geometry, Image};
    use sumi_proto::input::KEY;
    let l = AttachedDesktop {
        width: 400,
        height: 300,
        stride: 400,
        ..layout()
    };
    let mut d = Desk::with_pool(l.generation, 2).unwrap();
    d.state(state(1, true)).unwrap();
    let mut px = vec![0; 400 * 300];
    let blank = d.paint(&l, &mut px).unwrap().unwrap();
    let g = Geometry::new((400, 300), 240, 160).unwrap();
    d.publish(
        &l,
        Image {
            surface: 1,
            commit: 1,
            geometry: g,
        },
        "New",
        vec![0; 240 * 160],
    )
    .unwrap();
    let submitted = d
        .paint_slot(&l, 1, &mut vec![0; 400 * 300])
        .unwrap()
        .unwrap();
    assert_eq!(d.next_slot(), None);
    let has_input = |routes: Vec<(u64, Routing)>| {
        routes
            .into_iter()
            .any(|(_, r)| r.actions.iter().any(|a| matches!(a, Action::Input(_))))
    };
    let before = d.pointer();
    assert!(!has_input(d.seat_input(
        &l,
        &batch(1, &[(REL, 1, 25), (KEY, 4, 1), (BUTTON, 1, 1)])
    )));
    assert_eq!(d.pointer(), (before.0, before.1 + 25));
    ack(&mut d, blank, true);
    assert!(!has_input(d.seat_input(&l, &batch(1, &[(KEY, 4, 2)]))));
    ack(&mut d, submitted, true);
    assert!(!has_input(
        d.seat_input(&l, &batch(1, &[(KEY, 4, 0), (BUTTON, 1, 0)]))
    ));
    // The first key was lost, so the next one counts after a pause.
    let mut next = batch(1, &[(KEY, 4, 1)]);
    next.input.events[0].time_ns += 500_000_000;
    assert!(has_input(d.seat_input(&l, &next)));
}

// The compositor must be able to paint B while A's feedback is delayed.
// No third image is available until ownership is returned.
#[test]
fn two_images_overlap_without_reusing_the_first() {
    let l = screen();
    let mut d = Desk::with_pool(l.generation, 2).unwrap();
    let mut a = vec![0; 160 * 91];
    let mut b = a.clone();
    d.state(state(1, true)).unwrap();
    let first = d.paint(&l, &mut a).unwrap().unwrap();
    let frozen = a.clone();
    d.input(&l, &batch(1, &[(REL, 0, 20)]));
    let second = d
        .paint_slot(&l, 1, &mut b)
        .unwrap()
        .expect("second image stalled");
    assert_ne!(first.submission, second.submission);
    assert!(d.next_slot().is_none());
    assert!(d.paint_slot(&l, 0, &mut a).unwrap().is_none());
    assert_eq!(a, frozen);
    let id = Frame {
        epoch: first.epoch,
        generation: l.generation,
        submission: first.submission,
        slot: 0,
    };
    assert!(d.outcome(id, true).unwrap());
    assert!(d.next_slot().is_none());
    d.release(id).unwrap();
    assert_eq!(d.next_slot(), Some(0));
    assert!(d.release(id).is_err());
    ack(&mut d, second, true);
}

// Alternating slots have different contents even with one request at a time.
#[test]
fn alternating_slots_repair_pixels_missing_from_their_history() {
    let l = screen();
    let mut d = Desk::with_pool(l.generation, 2).unwrap();
    let mut buffers = [vec![123; 160 * 91], vec![123; 160 * 91]];
    d.state(state(1, true)).unwrap();
    for i in 0..6 {
        let pixels = &mut buffers[i % 2];
        d.input(
            &l,
            &batch(1, &[(REL, 0, if i % 3 == 0 { -45 } else { 22 })]),
        );
        let frame = d.paint_slot(&l, (i % 2) as u8, pixels).unwrap().unwrap();
        ack(&mut d, frame, true);
        let mut oracle = vec![123; pixels.len()];
        d.scene.unwrap().draw::<false>(
            &l,
            &mut oracle,
            sumi_proto::screen::Rect {
                x: 0,
                y: 0,
                w: l.width,
                h: l.height,
            },
            &d.store,
            #[cfg(feature = "desktop-tests")]
            &d.fixture,
        );
        assert!(pixels == &oracle, "stale image at step {i}");
    }
}

#[test]
fn fresh_epoch_repairs_both_slots_without_promoting_a_late_frame() {
    let l = screen();
    let mut d = Desk::with_pool(l.generation, 2).unwrap();
    let mut pixels = [vec![0; 160 * 91], vec![0; 160 * 91]];
    d.state(state(1, true)).unwrap();
    let a = d.paint_slot(&l, 0, &mut pixels[0]).unwrap().unwrap();
    d.input(&l, &batch(1, &[(REL, 0, 25)]));
    let b = d.paint_slot(&l, 1, &mut pixels[1]).unwrap().unwrap();
    let a = d.frames.lookup(a.submission).unwrap();
    let b = d.frames.lookup(b.submission).unwrap();
    d.state(state(2, false)).unwrap();
    d.state(state(3, true)).unwrap();
    assert_eq!(d.next_slot(), None);
    d.release(a).unwrap();
    assert_eq!(d.next_slot(), None, "two results still outstanding");
    assert!(!d.outcome(b, false).unwrap());
    assert_eq!(d.next_slot(), None, "both records still needed");
    d.release(b).unwrap();
    let c = d.paint_slot(&l, 1, &mut pixels[1]).unwrap().unwrap();
    assert_eq!(c.damage.rects[0].w, l.width);
    ack(&mut d, c, true);
    let promoted = d.presented;
    assert!(!d.outcome(a, true).unwrap());
    assert!(d.presented == promoted);
    assert!(d.frames.is_idle());
    assert!(d.paint_slot(&l, 0, &mut pixels[0]).unwrap().is_none());
}

#[test]
fn hidden_commit_does_not_inherit_the_replacement_credit_or_lose_restored_pixels() {
    use crate::state::{Geometry, Image};
    use sumi_proto::screen::Rect;
    let l = AttachedDesktop {
        width: 360,
        height: 190,
        stride: 368,
        ..layout()
    };
    let mut d = Desk::with_pool(l.generation, 2).unwrap();
    d.state(state(1, true)).unwrap();
    let mut a = vec![0xbad; 368 * 190];
    let mut b = a.clone();
    let g = Geometry::new((360, 190), 160, 100).unwrap();
    let publish = |desk: &mut Desk, id, color| {
        desk.publish(
            &l,
            Image {
                surface: id,
                commit: 1,
                geometry: g,
            },
            "Window",
            vec![color; 16000],
        )
        .unwrap();
    };
    publish(&mut d, 1, 0x806070);
    d.paint_slot(&l, 0, &mut a).unwrap().unwrap();
    let first = d.contribution(1, 1).unwrap();
    publish(&mut d, 2, 0xbbeedd);
    d.paint_slot(&l, 1, &mut b).unwrap().unwrap();
    let cover = d.contribution(2, 1).unwrap();
    assert!(d.contribution(1, 1).is_none());
    assert!(d.contribution(2, 2).is_none());
    assert!(d.outcome(cover, true).unwrap());
    assert!(!d.outcome(first, false).unwrap());
    assert!(d.accepts(1));
    assert_eq!(d.presented.unwrap().layers.top().unwrap().image.surface, 2);
    d.release(first).unwrap();
    d.remove_surface(2);
    let back = d.paint_slot(&l, 0, &mut a).unwrap().unwrap();
    assert!(back.damage.rects.contains(&g.outer()));
    assert_eq!(a[(g.content.y * l.stride + g.content.x) as usize], 0x806070);
    d.release(cover).unwrap();
    d.seat_input(&l, &batch(1, &[(REL, 0, 45)]));
    let next = d.paint_slot(&l, 1, &mut b).unwrap().unwrap();
    ack(&mut d, back, false);
    ack(&mut d, next, true);
    assert!(!d.accepts(1));
    assert!(d.presented.is_none());
    d.state(state(2, true)).unwrap();
    let recovery = d.paint_slot(&l, 0, &mut a).unwrap().unwrap();
    assert_eq!(
        recovery.damage.rects,
        [Rect {
            x: 0,
            y: 0,
            w: l.width,
            h: l.height
        }]
    );
    assert!(
        a.as_chunks::<368>()
            .0
            .iter()
            .all(|row| row[360..].iter().all(|p| *p == 0xbad))
    );
}

#[cfg(feature = "desktop-tests")]
#[test]
fn changed_fixture_pixels_repair_a_slot_even_when_its_tile_has_not_moved() {
    use sumi_proto::screen::Rect;
    let l = screen();
    let mut d = Desk::with_pool(l.generation, 2).unwrap();
    d.state(state(1, true)).unwrap();
    let mut slots = [vec![0; 160 * 91], vec![0; 160 * 91]];
    let mut pending = None;
    for i in 0..12u32 {
        let slot = (i % 2) as usize;
        d.seat_input(&l, &batch(1, &[(REL, 0, 1)]));
        d.fixture = vec![i + 1; 93 * 61];
        d.set_fixture(Some(Rect {
            x: 2 + slot as u32,
            y: 2,
            w: 93,
            h: 61,
        }));
        d.fixture_changed();
        let f = d
            .paint_slot(&l, slot as u8, &mut slots[slot])
            .unwrap()
            .unwrap();
        assert_eq!(slots[slot][5 * 160 + 5], i + 1);
        if let Some(previous) = pending.replace(f) {
            ack(&mut d, previous, true);
        }
    }
    ack(&mut d, pending.unwrap(), true);
    assert!(d.idle());
}

#[test]
fn fifo_damage_and_reused_images_independently_match_full_draws() {
    use sumi_proto::screen::Rect;
    let l = screen();
    let mut d = Desk::with_pool(l.generation, 2).unwrap();
    let mut output = vec![0xdededede; l.stride as usize * l.height as usize];
    let mut images = [output.clone(), output.clone()];
    let mut epoch = 1;
    let mut seed = 0x7d2539a5u32;
    d.state(state(epoch, true)).unwrap();
    let mut pending = None;
    for step in 0..600 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        if step % 41 == 0 {
            d.state(state(epoch + 1, false)).unwrap();
            if let Some(frame) = pending.take() {
                ack(&mut d, frame, false);
            }
            epoch += 2;
            d.state(state(epoch, true)).unwrap();
            output.fill(0xdededede);
        }
        let dx = (seed % 63) as i32 - 31;
        let dy = ((seed >> 10) % 49) as i32 - 24;
        d.input(
            &l,
            &batch(
                epoch,
                &[(REL, 0, dx), (REL, 1, dy), (BUTTON, 1, (seed >> 31) as i32)],
            ),
        );
        let slot = d.next_slot().unwrap();
        let pixels = &mut images[slot as usize];
        let frame = d.paint_slot(&l, slot, pixels).unwrap();
        if let Some(previous) = pending.take() {
            ack(&mut d, previous, true);
        }
        let mut oracle = vec![0xdededede; output.len()];
        d.scene.unwrap().draw::<false>(
            &l,
            &mut oracle,
            Rect {
                x: 0,
                y: 0,
                w: l.width,
                h: l.height,
            },
            &d.store,
            #[cfg(feature = "desktop-tests")]
            &d.fixture,
        );
        if let Some(frame) = frame {
            assert!(pixels == &oracle, "slot repair failed at {step}");
            for r in &frame.damage.rects {
                for y in r.y..r.y + r.h {
                    let start = (y * l.stride + r.x) as usize;
                    let range = start..start + r.w as usize;
                    output[range.clone()].copy_from_slice(&pixels[range]);
                }
            }
            pending = Some(frame);
        }
        assert!(output == oracle, "incorrect output damage at {step}");
    }
    if let Some(frame) = pending {
        ack(&mut d, frame, true);
    }
    assert!(d.frames.is_idle());
}

#[test]
fn new_caption_with_identical_pixels_invalidates_the_decoration() {
    let (mut d, l) = super::interaction::mapped();
    let previous = d.scene.unwrap();
    let mut image = previous.layers.top().unwrap().image;
    image.commit += 1;
    let pixels = d.store[&image.surface].pixels.clone();
    d.publish(&l, image, "* Notes", pixels).unwrap();
    assert_eq!(d.store[&image.surface].title, "* Notes");
    let damage = crate::damage::between(&l, Some(previous), d.scene.unwrap());
    assert!(damage.rects.contains(&image.geometry.outer()));
}

#[test]
fn changed_names_the_scenes_a_paint_would_compare_as_new() {
    let l = screen();
    let mut d = Desk::with_pool(l.generation, 2).unwrap();
    assert!(!d.changed(&l), "no seat state yet");
    d.state(state(1, true)).unwrap();
    assert!(d.changed(&l), "the first image");
    let mut a = vec![0; 160 * 91];
    let first = d.paint(&l, &mut a).unwrap().unwrap();
    assert!(!d.changed(&l));
    d.input(&l, &batch(1, &[(REL, 0, 20)]));
    assert!(d.changed(&l), "the software cursor moved");
    let mut b = a.clone();
    d.paint_slot(&l, 1, &mut b).unwrap().unwrap();
    assert!(!d.changed(&l), "the move is submitted");
    ack(&mut d, first, true);
    assert!(!d.changed(&l));
    // A skipped presentation suspends painting until a new epoch.
    let mut d = Desk::with_pool(l.generation, 2).unwrap();
    d.state(state(1, true)).unwrap();
    let first = d.paint(&l, &mut a).unwrap().unwrap();
    ack(&mut d, first, false);
    d.input(&l, &batch(1, &[(REL, 0, 20)]));
    assert!(!d.changed(&l), "suspended");
    assert!(d.paint(&l, &mut a).unwrap().is_none());
}
