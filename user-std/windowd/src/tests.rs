use super::*;
fn batch(epoch: u64, events: &[(u16, u16, i32)]) -> SeatInput {
    use sumi_proto::screen::{Input, ScreenInput};
    SeatInput {
        epoch,
        input: Input {
            events: events
                .iter()
                .map(|&(kind, code, value)| ScreenInput {
                    kind,
                    code,
                    value,
                    mods: 0,
                    time_ns: 7,
                })
                .collect(),
        },
    }
}
fn screen() -> AttachedDesktop {
    AttachedDesktop {
        width: 157,
        height: 91,
        stride: 160,
        ..layout()
    }
}
fn ack(d: &mut Desk, frame: SeatDamage, presented: bool) {
    d.shown(SeatShown {
        submission: frame.submission,
        presented,
        time_ns: if presented { 42 } else { 0 },
    })
    .unwrap();
}

#[test]
fn distant_move_damages_two_spans_and_freezes_the_submission() {
    let l = screen();
    let mut d = Desk::default();
    let mut pixels = vec![0; 160 * 91];
    d.state(state(1, true)).unwrap();
    let first = d.paint(&l, &mut pixels).unwrap().unwrap();
    let frozen = pixels.clone();
    for x in [-12, -20, -30] {
        d.input(&l, &batch(1, &[(REL, 0, x)]));
        assert!(d.paint(&l, &mut pixels).unwrap().is_none());
        assert_eq!(pixels, frozen);
    }
    ack(&mut d, first, true);
    pixels[0] = 123;
    let next = d.paint(&l, &mut pixels).unwrap().unwrap();
    let rects = &next.damage.rects;
    assert_eq!(rects.len(), 2);
    assert_eq!((rects[0].x, rects[1].x), (78, 16));
    assert_eq!(rects.iter().map(|r| r.w * r.h * 4).sum::<u32>(), 2352);
    assert_eq!(pixels[0], 123);
    assert_eq!(pixels[45 * 160 + 78], 0x8f8e89);
    ack(&mut d, next, true);
    for _ in 0..100 {
        assert!(d.paint(&l, &mut pixels).unwrap().is_none());
    }
}

#[test]
fn reset_forgets_buttons_and_skip_waits_for_a_new_epoch() {
    let l = screen();
    let mut d = Desk::default();
    let mut pixels = vec![0; 160 * 91];
    d.state(state(1, true)).unwrap();
    d.input(&l, &batch(1, &[(BUTTON, 1, 1)]));
    let frame = d.paint(&l, &mut pixels).unwrap().unwrap();
    assert_eq!(pixels[45 * 160 + 78], 0x262624);
    ack(&mut d, frame, false);
    assert!(d.paint(&l, &mut pixels).unwrap().is_none());
    d.state(state(2, true)).unwrap();
    d.input(&l, &batch(1, &[(BUTTON, 1, 1)]));
    d.input(&l, &batch(2, &[(REL, 0, i32::MAX), (REL, 1, i32::MAX)]));
    let next = d.paint(&l, &mut pixels).unwrap().unwrap();
    assert_eq!(next.damage.rects[0].w, l.width);
    assert_eq!(pixels[90 * 160 + 156], 0xd8d7d2);
    assert_eq!(pixels[90 * 160 + 157], 0);
    ack(&mut d, next, true);
    d.input(&l, &batch(2, &[(BUTTON, 1, 0), (REL, 2, 1)]));
    assert!(d.paint(&l, &mut pixels).unwrap().is_none());
}

#[test]
fn seeded_incremental_pixels_match_full_reconstruction() {
    let l = screen();
    let mut d = Desk::default();
    let mut pixels = vec![123; 160 * 91];
    let mut epoch = 1;
    let mut seed = 0x9e3779b9u32;
    d.state(state(epoch, true)).unwrap();
    for step in 0..1000 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        if step % 37 == 0 {
            d.state(state(epoch + 1, false)).unwrap();
            assert!(d.paint(&l, &mut pixels).unwrap().is_none());
            epoch += 2;
            d.state(state(epoch, true)).unwrap();
        }
        let dx = (seed % 55) as i32 - 27;
        let dy = ((seed >> 12) % 31) as i32 - 15;
        let mut events = vec![(REL, 0, dx), (REL, 1, dy), (BUTTON, 1, (seed >> 31) as i32)];
        if step % 29 == 0 {
            events.push((sumi_proto::input::KEY, 0x2c, 1));
        }
        d.input(&l, &batch(epoch, &events));
        #[cfg(feature = "desktop-tests")]
        if step % 7 == 0 {
            d.fixture.resize(40 * 30, 0x123456);
            d.set_fixture((step % 21 != 0).then_some(sumi_proto::screen::Rect {
                x: seed % 130,
                y: 35,
                w: 40,
                h: 30,
            }));
        }
        if let Some(frame) = d.paint(&l, &mut pixels).unwrap() {
            assert!(sumi_proto::window::contained(
                &frame.damage,
                l.width,
                l.height
            ));
            ack(&mut d, frame, true);
        }
        let mut oracle = vec![123; pixels.len()];
        d.scene.unwrap().draw(
            &l,
            &mut oracle,
            sumi_proto::screen::Rect {
                x: 0,
                y: 0,
                w: l.width,
                h: l.height,
            },
            #[cfg(feature = "desktop-tests")]
            &d.fixture,
        );
        assert!(pixels == oracle, "mismatch at step {step}");
    }
}

fn state(epoch: u64, enabled: bool) -> SeatState {
    SeatState {
        epoch,
        foreground: enabled,
        enabled,
    }
}
fn layout() -> AttachedDesktop {
    AttachedDesktop {
        generation: 1,
        width: 3,
        height: 2,
        stride: 4,
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    }
}
#[test]
fn no_reuse_until_exact_ack_even_after_switch() {
    let mut d = Desk::default();
    let mut pixels = [123; 8];
    let l = layout();
    d.state(state(1, false)).unwrap();
    assert!(d.paint(&l, &mut pixels).unwrap().is_none());
    d.state(state(2, true)).unwrap();
    assert_eq!(d.paint(&l, &mut pixels).unwrap().unwrap().submission, 1);
    assert_eq!(&pixels[..4], &[0x8f8e89, 0x8f8e89, 0x8f8e89, 123]);
    d.state(state(3, false)).unwrap();
    d.state(state(4, true)).unwrap();
    assert!(!d.accepts(2));
    assert!(d.state(state(4, true)).is_err());
    let mut ack = SeatShown {
        submission: 2,
        presented: false,
        time_ns: 0,
    };
    assert!(d.shown(ack.clone()).is_err());
    assert!(d.paint(&l, &mut pixels).unwrap().is_none());
    ack.submission = 1;
    assert!(!d.shown(ack).unwrap());
    assert_eq!(d.paint(&l, &mut pixels).unwrap().unwrap().epoch, 4);
    assert!(
        d.shown(SeatShown {
            submission: 2,
            presented: true,
            time_ns: 7
        })
        .unwrap()
    );
    assert!(d.paint(&l, &mut pixels).unwrap().is_none());
}
#[test]
fn channels_and_quota() {
    let mut l = layout();
    l.red_shift = 0;
    l.blue_shift = 16;
    let mut d = Desk::default();
    d.state(state(1, true)).unwrap();
    let mut pixels = [123; 8];
    d.paint(&l, &mut pixels).unwrap();
    assert_eq!(pixels[0], 0x898e8f);
    assert_eq!(pixels[7], 123);
    l.width = 1920;
    l.stride = 1920;
    l.height = 1170;
    assert_eq!(mapping_len(&l).unwrap().div_ceil(4096), MAX_PAGES);
    l.height += 1;
    assert_eq!(mapping_len(&l), None);
    l.width = 1280;
    l.stride = 1280;
    l.height = 770;
    assert_eq!(mapping_len(&l).unwrap().div_ceil(4096), 963);
}
