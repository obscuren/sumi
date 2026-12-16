use super::*;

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
