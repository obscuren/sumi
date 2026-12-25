use super::*;
mod chooser;
mod family;
mod interaction;
mod kept;
mod layers;
mod listing;
mod manage;
mod observe;
mod plane;
mod room;
mod scanout;
mod seen;
mod spaces;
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

/// A frame with all that there is now comes on the screen.
fn show_all(d: &mut Desk) {
    d.presented = d.scene.map(|s| d.view(s.settled()));
    d.arrive();
}
/// All that there is now has been seen, some time ago, and nobody has typed since.
/// The next picture is a whole one, as after a change of the screen.
fn settle(d: &mut Desk) {
    let presented = d.presented.take();
    show_all(d);
    d.follow();
    d.controls.pause = Default::default();
    d.presented = presented;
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
        assert!(pixels == oracle, "mismatch at step {step}");
    }
}

fn state(epoch: u64, enabled: bool) -> SeatState {
    SeatState {
        watch: None,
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
    l.height = 1200;
    assert_eq!(mapping_len(&l).unwrap().div_ceil(4096), MAX_PAGES);
    l.height += 1;
    assert_eq!(mapping_len(&l), None);
    l.width = 1280;
    l.stride = 1280;
    l.height = 800;
    assert_eq!(mapping_len(&l).unwrap().div_ceil(4096), 1000);
}

mod application {
    use super::{Desk, ack, layout, state as seat};
    use crate::state::{Geometry, Hit, Image, Phase, Surface};
    use sumi_proto::{
        BAD_MESSAGE, BUSY, NO_SPACE, NOT_FOUND, UNAVAILABLE,
        screen::{Damage, Rect},
        window::*,
    };
    fn geometry() -> Geometry {
        Geometry::new((1280, 770), 480, 300).unwrap()
    }
    fn buffer() -> RegisterBuffer {
        RegisterBuffer {
            width: 480,
            height: 300,
            format: XRGB8888,
        }
    }
    fn commit(commit: u64) -> Commit {
        Commit {
            serial: 1,
            buffer: 1,
            commit,
            damage: Damage {
                rects: vec![Rect {
                    x: 0,
                    y: 0,
                    w: 480,
                    h: 300,
                }],
            },
        }
    }
    fn surface() -> Surface<u64> {
        let mut s = Surface::new(1, geometry());
        s.register(&buffer(), Ok).unwrap();
        s
    }
    fn shown(submission: u64) -> SeatShown {
        SeatShown {
            submission,
            presented: true,
            time_ns: 7,
        }
    }
    #[test]
    fn frame_boundaries_and_control_priority() {
        let g = geometry();
        assert_eq!(
            g.outer(),
            Rect {
                x: 96,
                y: 80,
                w: 488,
                h: 332
            }
        );
        for (x, y, want) in [
            (95, 92, Hit::Desk),
            (96, 80, Hit::Border),
            (584, 80, Hit::Desk),
            (100, 107, Hit::Title),
            (100, 108, Hit::Content),
            (579, 395, Hit::Content),
            (559, 87, Hit::Close),
            (576, 104, Hit::Close),
            (577, 104, Hit::Title),
            (567, 396, Hit::Content),
            (568, 396, Hit::Content),
            (583, 411, Hit::Border),
            (583, 412, Hit::Desk),
        ] {
            assert_eq!(g.hit(x, y), want, "{x} {y}");
        }
    }
    #[test]
    fn initial_size_respects_negotiated_limits_and_leaves_panel_room() {
        let size = |features| {
            Geometry::initial((1280, 800), 1104, 640, features)
                .unwrap()
                .content
        };
        assert_eq!((size(0).w, size(0).h), (800, 600));
        let gallery = size(FEATURE_POLICY);
        assert_eq!((gallery.w, gallery.h), (1104, 640));
        let max = Geometry::initial((1280, 800), u32::MAX, u32::MAX, FEATURE_POLICY).unwrap();
        assert!(max.outer().w <= 1280 && max.outer().h <= 800 - 96);
    }
    #[test]
    fn smallest_desk_and_maximum_extent() {
        assert_eq!(Geometry::new((167, 132), 160, 100), Err(NO_SPACE));
        assert_eq!(Geometry::new((168, 131), 160, 100), Err(NO_SPACE));
        assert_eq!(
            Geometry::new((168, 132), 0, 0).unwrap().outer(),
            Rect {
                x: 0,
                y: 0,
                w: 168,
                h: 132
            }
        );
        let m = Geometry::new((1920, 1170), u32::MAX, u32::MAX)
            .unwrap()
            .content;
        assert_eq!((m.w, m.h), (800, 600));
    }
    #[test]
    fn allocation_errors_and_bad_requests_do_not_consume_a_slot() {
        let mut s = Surface::<u64>::new(1, geometry());
        for b in [
            RegisterBuffer {
                width: u32::MAX,
                ..buffer()
            },
            RegisterBuffer {
                height: 0,
                ..buffer()
            },
            RegisterBuffer {
                format: XRGB8888 + 1,
                ..buffer()
            },
        ] {
            assert_eq!(s.register(&b, |_| panic!()), Err(BAD_MESSAGE));
        }
        assert_eq!(s.register(&buffer(), |_| Err(NO_SPACE)), Err(NO_SPACE));
        let b = s
            .register(&buffer(), |n| {
                assert_eq!(n, 576000);
                Ok(n)
            })
            .unwrap();
        assert_eq!((b.buffer, b.stride_bytes), (1, 1920));
    }
    #[test]
    fn alpha_requires_negotiation_and_is_stored_per_buffer() {
        let mut s = Surface::negotiated(1, geometry(), FEATURE_ALPHA);
        let id = s
            .register(
                &RegisterBuffer {
                    format: ARGB8888,
                    ..buffer()
                },
                Ok,
            )
            .unwrap()
            .buffer;
        assert_eq!(s.format(id), Ok(ARGB8888));
        let other = s.register(&buffer(), Ok).unwrap().buffer;
        assert_eq!(s.format(other), Ok(XRGB8888));
        s.unregister(id).unwrap();
        assert!(s.format(id).is_err());
    }
    #[test]
    fn resize_never_owns_four_buffers_and_drops_every_handle_once() {
        use std::cell::Cell;
        struct Count<'a>(&'a Cell<u32>);
        impl Drop for Count<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() - 1);
            }
        }
        let count = Cell::new(0);
        let alloc = |_| {
            count.set(count.get() + 1);
            Ok(Count(&count))
        };
        let mut s = Surface::new(1, geometry());
        for _ in 0..2 {
            s.register(&buffer(), alloc).unwrap();
        }
        assert_eq!(s.register(&buffer(), alloc), Err(NO_SPACE));
        s.geometry = Geometry::new((1280, 770), 800, 600).unwrap();
        s.serial = 2;
        let big = RegisterBuffer {
            width: 800,
            height: 600,
            ..buffer()
        };
        s.register(&big, alloc).unwrap();
        assert_eq!(s.register(&big, alloc), Err(NO_SPACE));
        assert_eq!(count.get(), 3);
        assert!(matches!(
            s.accept(
                &Commit {
                    serial: 2,
                    ..commit(1)
                },
                1,
                |_| Ok(())
            ),
            Err(BAD_MESSAGE)
        ));
        s.unregister(1).unwrap();
        assert_eq!(s.unregister(1), Err(NOT_FOUND));
        assert_eq!(s.register(&big, alloc).unwrap().buffer, 4);
        drop(s);
        assert_eq!(count.get(), 0);
    }
    #[test]
    fn a_refused_buffer_leaves_the_window_as_it_was() {
        let no_memory = sumi_proto::from_error(sumi_abi::Error::NoMemory);
        let mut s = Surface::new(1, geometry());
        let old = s.register(&buffer(), Ok).unwrap().buffer;
        assert!(s.drawable());
        s.geometry = Geometry::new((1280, 770), 800, 600).unwrap();
        s.serial = 2;
        // The old one is still held, but it has not the size of the window.
        assert!(!s.drawable());
        // One side alone does not make it fit.
        for (w, h) in [(480, 600), (800, 300)] {
            s.geometry = Geometry::new((1280, 770), w, h).unwrap();
            assert!(!s.drawable());
        }
        s.geometry = Geometry::new((1280, 770), 800, 600).unwrap();
        s.unregister(old).unwrap();
        let big = RegisterBuffer {
            width: 800,
            height: 600,
            ..buffer()
        };
        for _ in 0..3 {
            assert_eq!(s.register(&big, |_| Err(no_memory)), Err(no_memory));
            assert!(!s.drawable());
            assert_eq!(s.buffer_usage(), (0, 0));
        }
        // The same window goes on once there is memory.
        s.register(&big, Ok).unwrap();
        assert!(s.drawable());
    }
    #[test]
    fn a_picture_that_no_frame_shows_ends_when_it_was_taken() {
        let mut s = surface();
        assert_eq!(s.taken(5), None);
        s.accept(&commit(1), 1, |_| Ok(())).unwrap();
        // Not while it is read, and not once a frame has it.
        assert_eq!(s.taken(5), None);
        s.release().unwrap();
        assert!(s.pending.is_some());
        let done = FrameDone {
            commit: 1,
            time_ns: 5,
        };
        assert_eq!(s.taken(5), Some(done));
        assert!(s.pending.is_none());
        s.accept(&commit(2), 1, |_| Ok(())).unwrap();
        s.release().unwrap();
        assert!(s.submitted(9, 1));
        assert_eq!(s.taken(6), None);
        assert_eq!(s.done(&shown(9)).unwrap().commit, 2);
    }
    #[test]
    fn neighbour_presents_during_resize_pressure_and_all_copy_credits_return() {
        use crate::budget::{Copies, Limits};

        let pool = Copies::new(Limits::fixture());
        let pages = |w: u32, h: u32| (u64::from(w) * u64::from(h) * 4).div_ceil(4096);
        let capacity = pages(MAX_WIDTH, MAX_HEIGHT) + 2 * pages(480, 300);
        let reserve = |r: Rect| pool.reserve(pages(r.w, r.h));
        let mut neighbour = surface();
        let mut resizing = Surface::new(2, geometry());
        let mut old = resizing.register(&buffer(), Ok).unwrap().buffer;
        // Leave just enough room for both copies at the larger size.
        let load = pool
            .reserve(capacity - pages(800, 600) - pages(480, 300))
            .unwrap();
        for id in 1..=64 {
            let (w, h) = if id % 2 == 1 { (800, 600) } else { (480, 300) };
            resizing.geometry = Geometry::new((1280, 770), w, h).unwrap();
            resizing.serial += 1;
            let req = RegisterBuffer {
                width: w,
                height: h,
                ..buffer()
            };
            let current = resizing.register(&req, Ok).unwrap().buffer;
            let spare = resizing.register(&req, Ok).unwrap().buffer;
            assert_eq!(resizing.register(&req, |_| panic!()), Err(NO_SPACE));
            let mut frame = Commit {
                buffer: current,
                serial: resizing.serial - 1,
                ..commit(id)
            };
            assert_eq!(
                resizing.accept::<()>(&frame, 1, |_| panic!()),
                Err(UNAVAILABLE)
            );
            frame.serial += 1;
            let (_, busy) = resizing.accept(&frame, 1, reserve).unwrap();
            assert_eq!(resizing.unregister(current), Err(BUSY));

            let (_, copy) = neighbour.accept(&commit(id), 1, reserve).unwrap();
            if w == 800 {
                assert!(!pool.available(1));
            }
            drop(copy);
            assert_eq!(
                neighbour.release(),
                Some(Released {
                    buffer: 1,
                    commit: id
                })
            );
            assert_eq!(neighbour.release(), None);
            assert!(neighbour.submitted(1000 + id, 1));
            assert_eq!(neighbour.done(&shown(1000 + id)).unwrap().commit, id);

            drop(busy);
            assert_eq!(
                resizing.release(),
                Some(Released {
                    buffer: current,
                    commit: id
                })
            );
            assert_eq!(resizing.release(), None);
            assert!(resizing.submitted(2000 + id, 1));
            assert_eq!(resizing.done(&shown(2000 + id)).unwrap().commit, id);
            resizing.unregister(old).unwrap();
            resizing.unregister(spare).unwrap();
            old = current;
        }
        resizing.unregister(old).unwrap();
        neighbour.unregister(1).unwrap();
        drop(load);
        assert!(pool.available(capacity));
    }
    #[test]
    fn refusal_precedes_copy_and_commit_id_consumption() {
        let mut s = surface();
        for (c, error) in [
            (
                Commit {
                    buffer: 666,
                    ..commit(1)
                },
                NOT_FOUND,
            ),
            (
                Commit {
                    serial: 2,
                    ..commit(1)
                },
                UNAVAILABLE,
            ),
            (
                Commit {
                    damage: Damage {
                        rects: vec![Rect {
                            x: u32::MAX,
                            y: 0,
                            w: 1,
                            h: 1,
                        }],
                    },
                    ..commit(1)
                },
                BAD_MESSAGE,
            ),
            (commit(0), BAD_MESSAGE),
        ] {
            assert_eq!(s.accept::<()>(&c, 1, |_| panic!()), Err(error));
        }
        assert_eq!(
            s.accept::<()>(&commit(1), 1, |_| Err(NO_SPACE)),
            Err(NO_SPACE)
        );
        assert_eq!(s.release(), None);
        assert_eq!(s.discard(COPY_FAILED), None);
        s.accept(&commit(1), 1, |_| Ok(())).unwrap();
        assert_eq!(s.unregister(1), Err(BUSY));
        assert_eq!(s.discard(COPY_FAILED), None);
        assert_eq!(s.release().unwrap().commit, 1);
        assert_eq!(s.release(), None);
        assert_eq!(s.discard(COPY_FAILED).unwrap().commit, 1);
        assert_eq!(s.discard(COPY_FAILED), None);
        assert_eq!(
            s.accept::<()>(&commit(1), 1, |_| panic!()),
            Err(BAD_MESSAGE)
        );
    }
    #[test]
    fn release_unlocks_unregister_but_not_commit_credit() {
        let mut s = surface();
        s.accept(&commit(1), 1, |_| Ok(())).unwrap();
        s.release().unwrap();
        assert_eq!(s.accept::<()>(&commit(2), 1, |_| panic!()), Err(BUSY));
        s.unregister(1).unwrap();
        s.submitted(5, 2);
        assert_eq!(s.pending.unwrap().phase, Phase::Ready);
        s.submitted(7, 1);
        assert_eq!(s.done(&shown(6)), None);
        assert_eq!(s.done(&shown(7)).unwrap().commit, 1);
        assert_eq!(s.done(&shown(7)), None);
        assert_eq!(s.discard(HIDDEN), None);
    }
    #[test]
    fn later_frame_can_present_the_same_commit_before_the_first_result() {
        let mut s = surface();
        s.accept(&commit(1), 1, |_| Ok(())).unwrap();
        assert_eq!(s.release().unwrap().commit, 1);
        s.submitted(41, 1);
        s.submitted(42, 2);
        s.submitted(43, 1);
        assert!(s.done(&shown(42)).is_none());
        assert_eq!(s.done(&shown(43)).unwrap().commit, 1);
        s.accept(&commit(2), 1, |_| Ok(())).unwrap();
        s.release().unwrap();
        s.submitted(44, 1);
        assert!(s.done(&shown(41)).is_none());
        assert_eq!(s.done(&shown(44)).unwrap().commit, 2);
        assert!(s.done(&shown(44)).is_none());
    }
    #[test]
    fn skip_is_terminal_only_after_the_last_contributing_frame() {
        let mut s = surface();
        for id in 1..=2 {
            s.accept(&commit(id), 3, |_| Ok(())).unwrap();
            s.release().unwrap();
            assert!(!s.submitted(0, 3));
            assert!(!s.submitted(5, 2));
            assert!(s.submitted(id * 10, 3));
            assert!(!s.submitted(id * 10, 3));
            assert!(s.submitted(id * 10 + 1, 3));
            assert!(s.skipped(id * 10).is_none());
            assert!(s.skipped(id * 10).is_none());
            assert!(s.done(&shown(id * 10)).is_none());
            assert!(s.release().is_none());
            if id == 1 {
                assert_eq!(s.done(&shown(id * 10 + 1)).unwrap().commit, id);
            } else {
                assert_eq!(s.skipped(id * 10 + 1).unwrap().commit, id);
            }
            assert!(s.pending.is_none());
            assert!(s.skipped(id * 10 + 1).is_none());
        }
    }
    #[test]
    fn hide_in_each_phase_then_deliver_late_ack() {
        for step in 0..3 {
            let mut s = surface();
            s.accept(&commit(1), 1, |_| Ok(())).unwrap();
            let mut releases = 0;
            if step >= 1 {
                releases += usize::from(s.release().is_some());
            }
            if step == 2 {
                s.submitted(7, 1);
            }
            releases += usize::from(s.release().is_some());
            assert_eq!(releases, 1);
            assert_eq!(s.discard(HIDDEN).unwrap().commit, 1);
            s.accept(&commit(2), 3, |_| Ok(())).unwrap();
            s.release().unwrap();
            s.submitted(8, 3);
            assert_eq!(s.done(&shown(7)), None);
            assert_eq!(s.done(&shown(8)).unwrap().commit, 2);
        }
    }
    #[test]
    fn all_edges_padded_stride_cursor_and_erase_match_full_redraw() {
        let l = AttachedDesktop {
            width: 257,
            height: 191,
            stride: 271,
            ..layout()
        };
        let mut d = Desk::default();
        d.state(seat(1, true)).unwrap();
        let mut pixels = vec![0xfeedface; 271 * 191 + 2];
        for i in 0..6 {
            if i == 5 {
                d.remove()
            } else {
                let mut g = Geometry::new((257, 191), 160, 100).unwrap();
                g.content.x = 4 + (i % 2) * (257 - 168);
                g.content.y = 28 + (i / 2 % 2) * (191 - 132);
                let image = Image {
                    surface: 9,
                    commit: u64::from(i + 1),
                    geometry: g,
                };
                d.apply_shape(image.surface, image.geometry);
                d.publish(&l, image, "Frame", vec![0xabc000 + i; 16000])
                    .unwrap();
            }
            let frame = d.paint(&l, &mut pixels[1..=271 * 191]).unwrap().unwrap();
            let mut full = vec![0xfeedface; pixels.len()];
            d.scene.unwrap().draw::<false>(
                &l,
                &mut full[1..=271 * 191],
                Rect {
                    x: 0,
                    y: 0,
                    w: 257,
                    h: 191,
                },
                &d.store,
                #[cfg(feature = "desktop-tests")]
                &[],
            );
            assert_eq!(pixels, full);
            assert!(
                pixels[1..=271 * 191]
                    .as_chunks::<271>()
                    .0
                    .iter()
                    .all(|row| row[257..].iter().all(|p| *p == 0xfeedface))
            );
            if i == 0 {
                assert_eq!(pixels[1], 0x5e5e5a);
                assert_eq!(pixels[1 + 28 * 271 + 4], 0xabc000);
                assert_eq!(pixels[1 + 12 * 271 + 84], 0xd8d7d2);
            }
            ack(&mut d, frame, true);
            assert_eq!(d.empty_presented(), i == 5);
            assert_eq!(d.paint(&l, &mut pixels[1..=271 * 191]), Ok(None));
        }
    }
}
