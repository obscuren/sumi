use super::*;
use sumi_abi::Error;
use sumi_proto::{
    screen::Rect,
    window::{ENTER, seat, watch},
};

fn desktop(l: &AttachedDesktop) -> Desk {
    let mut d = Desk::with_seat(l.generation, seat::SLOTS, seat::POINTER_VERSION).unwrap();
    d.state(state(1, true)).unwrap();
    d
}

fn submit(d: &mut Desk, l: &AttachedDesktop, slot: u8, pixels: &mut [u32]) -> Frame {
    let f = d.paint_slot(l, slot, pixels).unwrap().unwrap();
    d.frames.lookup(f.submission).unwrap()
}

fn submission(d: &Desk, f: SeatDamage) -> seat::Submit {
    let id = d.frames.lookup(f.submission).unwrap();
    seat::Submit {
        generation: id.generation,
        epoch: f.epoch,
        slot: id.slot,
        submission: f.submission,
        damage: f.damage,
    }
}

fn flush_pointer(
    d: &mut Desk,
    now: impl Fn() -> u64,
    send: impl FnOnce(&seat::Pointer) -> Result<(), Error>,
) -> Result<(), Error> {
    d.send_update(None, &mut [0; 128], now, |wire, serial| {
        let p = seat::Pointer::decode(wire).unwrap();
        assert_eq!(serial, Some(p.serial));
        send(&p)
    })
}

fn sent(d: &mut Desk) -> Option<seat::Pointer> {
    let mut request = None;
    flush_pointer(
        d,
        || u64::MAX - 1,
        |p| {
            request = Some(p.clone());
            Ok(())
        },
    )
    .unwrap();
    request
}

fn done(p: &seat::Pointer, presented: bool) -> seat::PointerDone {
    seat::PointerDone {
        generation: p.generation,
        epoch: p.epoch,
        serial: p.serial,
        presented,
        ready_ns: if presented { 17 } else { 0 },
        backend_ns: if presented { 29 } else { 0 },
    }
}

#[test]
fn legacy_watch_and_inactive_seats_never_offer_a_pointer() {
    let l = screen();
    let mut pixels = vec![0; 160 * 91];
    for (version, count) in [(1, 1), (seat::VERSION, 2), (seat::DIRECT_VERSION, 2)] {
        let mut d = Desk::with_seat(l.generation, count, version).unwrap();
        d.state(state(1, true)).unwrap();
        let f = submit(&mut d, &l, 0, &mut pixels);
        assert_eq!(pixels[45 * 160 + 78], 0xd8d7d2);
        if version == seat::DIRECT_VERSION {
            assert!(d.direct_done(f).unwrap());
        } else {
            assert!(d.outcome(f, true).unwrap());
            d.release(f).unwrap();
        }
        d.seat_input(&l, &batch(1, &[(REL, 0, 7)]));
        assert!(sent(&mut d).is_none());
        assert!(d.paint(&l, &mut pixels).unwrap().is_some());
    }
    assert!(Desk::with_seat(l.generation, 1, seat::POINTER_VERSION).is_err());
    let mut d = desktop(&l);
    d.state(state(2, false)).unwrap();
    assert!(d.paint(&l, &mut pixels).unwrap().is_none());
    assert!(sent(&mut d).is_none());
    let mut watching = state(3, true);
    watching.watch = Some(watch::Watch {
        generation: l.generation,
        owner: 1,
        target: 2,
        operation: watch::CAPTURE,
    });
    d.state(watching).unwrap();
    let f = d.paint(&l, &mut pixels).unwrap().unwrap();
    ack(&mut d, f, true);
    assert_eq!(pixels[45 * 160 + 78], 0xd8d7d2);
    assert!(sent(&mut d).is_none());
}

#[test]
fn movement_button_and_picker_coalesce_without_painting_or_skipping_input() {
    let l = screen();
    let mut d = desktop(&l);
    let mut pixels = vec![123; 160 * 91];
    let first = submit(&mut d, &l, 0, &mut pixels);
    assert!(
        pixels
            .as_chunks::<160>()
            .0
            .iter()
            .all(|row| row[..157] == [0x8f8e89; 157] && row[157..] == [123; 3])
    );
    d.seat_input(&l, &batch(1, &[(REL, 0, -4)]));
    assert!(sent(&mut d).is_none());
    assert!(d.paint_slot(&l, 1, &mut pixels).unwrap().is_none());
    assert!(d.direct_done(first).unwrap());
    assert!(!d.presentation_ready());
    let p = sent(&mut d).unwrap();
    assert_eq!(
        (p.serial, p.x, p.y, p.ink, p.paper),
        (1, 74, 45, 0x262624, 0xd8d7d2)
    );
    for dx in [-16, 20, 2] {
        d.seat_input(&l, &batch(1, &[(REL, 0, dx)]));
        assert!(sent(&mut d).is_none());
        assert!(d.paint(&l, &mut pixels).unwrap().is_none());
    }
    d.seat_input(&l, &batch(1, &[(BUTTON, 1, 1)]));
    assert!(d.pointer_done(&done(&p, true)).unwrap());
    assert!(d.presentation_ready());
    assert!(!d.pointer_settled(), "coalesced motion still needs a send");
    let p = sent(&mut d).unwrap();
    assert_eq!(
        (p.serial, p.x, p.y, p.ink, p.paper),
        (2, 80, 45, 0xd8d7d2, 0x262624)
    );
    assert!(!p.picking);
    d.pointer_done(&done(&p, true)).unwrap();
    d.seat_input(&l, &batch(1, &[(BUTTON, 1, 0)]));
    d.start_pick(9, 0).unwrap();
    d.seat_input(&l, &batch(1, &[(REL, 0, i32::MAX), (REL, 1, i32::MAX)]));
    let p = sent(&mut d).unwrap();
    assert!(p.picking);
    assert_eq!((p.x, p.y), (156, 90));
    d.pointer_done(&done(&p, true)).unwrap();
    assert!(d.pointer_settled());
    assert!(sent(&mut d).is_none());
    assert!(d.paint(&l, &mut pixels).unwrap().is_none());
    d.cancel_pick(9).unwrap();
    assert!(!d.pointer_settled());
    assert!(!sent(&mut d).unwrap().picking);
    assert!(d.frames.is_idle());
}

#[test]
fn only_the_known_stale_reply_returns_pointer_credit_across_a_switch() {
    let l = screen();
    let mut d = desktop(&l);
    let mut pixels = vec![0; 160 * 91];
    let first = submit(&mut d, &l, 0, &mut pixels);
    d.direct_done(first).unwrap();
    let old = done(&sent(&mut d).unwrap(), false);
    d.state(state(2, false)).unwrap();
    d.state(state(3, true)).unwrap();
    let fresh = submit(&mut d, &l, 0, &mut pixels);
    d.direct_done(fresh).unwrap();
    for wrong in [
        seat::PointerDone { epoch: 3, ..old },
        seat::PointerDone {
            generation: 99,
            ..old
        },
        seat::PointerDone { serial: 2, ..old },
    ] {
        assert_eq!(d.pointer_done(&wrong), Err(BAD_MESSAGE));
        assert!(sent(&mut d).is_none());
    }
    assert!(!d.pointer_done(&old).unwrap());
    assert!(!d.presentation_ready());
    let p = sent(&mut d).unwrap();
    assert_eq!((p.epoch, p.serial), (3, 2));
    assert_eq!(d.pointer_done(&old), Err(BAD_MESSAGE));
    assert!(d.pointer_done(&done(&p, true)).unwrap());
    assert_eq!(d.pointer_done(&done(&p, true)), Err(BAD_MESSAGE));
    assert!(d.presentation_ready());
}

#[test]
fn rejected_pointer_preserves_busy_leases_and_repairs_both_images() {
    let l = screen();
    let mut d = desktop(&l);
    let mut a = vec![123; 160 * 91];
    let mut b = a.clone();
    let first = submit(&mut d, &l, 0, &mut a);
    d.direct_done(first).unwrap();
    let pending = sent(&mut d).unwrap();
    d.scene.as_mut().unwrap().theme.desk = sumi_style::Rgb(7, 8, 9);
    let second = submit(&mut d, &l, 1, &mut b);
    d.scene.as_mut().unwrap().theme.desk = sumi_style::Rgb(1, 2, 3);
    let third = submit(&mut d, &l, 0, &mut a);
    d.seat_input(&l, &batch(1, &[(REL, 0, 12)]));
    assert!(d.pointer_done(&done(&pending, false)).unwrap());
    assert_eq!(d.next_slot(), None);
    assert!(!d.presentation_ready());
    assert!(d.paint(&l, &mut a).unwrap().is_none());
    assert_eq!(a[45 * 160 + 90], 0x010203);
    assert!(d.direct_done(second).unwrap());
    let recovery = d.paint_slot(&l, 1, &mut b).unwrap().unwrap();
    assert_eq!(
        recovery.damage.rects,
        [Rect {
            x: 0,
            y: 0,
            w: 157,
            h: 91
        }]
    );
    assert_eq!(b[45 * 160 + 90], 0xd8d7d2);
    assert!(d.direct_done(third).unwrap());
    assert!(!d.presentation_ready());
    ack(&mut d, recovery, true);
    assert!(d.presentation_ready());
    d.seat_input(&l, &batch(1, &[(REL, 0, 20)]));
    assert!(sent(&mut d).is_none());
    // Poison a released slot outside the next cursor damage. Its unknown
    // history requires a complete reconstruction, preserving padding.
    a[0] = 77;
    let next = d.paint(&l, &mut a).unwrap().unwrap();
    assert_eq!((a[0], a[159], a[45 * 160 + 110]), (0x010203, 123, 0xd8d7d2));
    ack(&mut d, next, true);
    d.state(state(2, true)).unwrap();
    let fresh = submit(&mut d, &l, 0, &mut a);
    assert_eq!(a[45 * 160 + 110], 0x010203);
    d.direct_done(fresh).unwrap();
    assert_eq!(sent(&mut d).unwrap().serial, 2);
}

#[test]
fn a_copied_v4_image_requires_software_before_the_first_pointer() {
    let l = screen();
    let mut d = desktop(&l);
    let mut pixels = vec![0; 160 * 91];
    let f = submit(&mut d, &l, 0, &mut pixels);
    assert!(d.outcome(f, true).unwrap());
    assert!(!d.presentation_ready());
    assert!(sent(&mut d).is_none());
    assert!(d.paint(&l, &mut pixels).unwrap().is_none());
    d.release(f).unwrap();
    let redraw = d.paint(&l, &mut pixels).unwrap().unwrap();
    assert_eq!(redraw.damage.rects[0].w, l.width);
    assert_eq!(pixels[45 * 160 + 78], 0xd8d7d2);
    ack(&mut d, redraw, true);
    assert!(d.presentation_ready());
    assert!(sent(&mut d).is_none());
}

#[test]
fn each_credit_can_progress_while_the_other_is_busy() {
    let l = screen();
    let mut d = desktop(&l);
    let mut pixels = vec![0; 160 * 91];
    let mut wire = [0; 2048];
    let first = submit(&mut d, &l, 0, &mut pixels);
    d.direct_done(first).unwrap();
    let p = sent(&mut d).unwrap();
    for (slot, color) in [(0, 17), (1, 21)] {
        d.scene.as_mut().unwrap().theme.desk = sumi_style::Rgb(color, 2, 3);
        let frame = d.paint_slot(&l, slot, &mut pixels).unwrap().unwrap();
        let command = submission(&d, frame);
        let mut wrote = false;
        d.send_update(
            Some(command.clone()),
            &mut wire,
            || 1,
            |bytes, serial| {
                assert_eq!(serial, None);
                assert_eq!(seat::Submit::decode(bytes).unwrap(), command);
                wrote = true;
                Ok(())
            },
        )
        .unwrap();
        assert!(wrote);
    }
    assert_eq!(d.next_slot(), None);
    d.seat_input(&l, &batch(1, &[(REL, 0, 7)]));
    d.pointer_done(&done(&p, true)).unwrap();
    let moved = sent(&mut d).unwrap();
    assert_eq!((moved.serial, moved.x), (2, 85));
    assert_eq!(d.next_slot(), None);
}

#[test]
fn failed_combined_offer_never_retries_an_irrevocable_frame_as_a_move() {
    let l = screen();
    let mut d = desktop(&l);
    let mut pixels = vec![0; 160 * 91];
    let first = submit(&mut d, &l, 0, &mut pixels);
    d.direct_done(first).unwrap();
    d.scene.as_mut().unwrap().theme.desk = sumi_style::Rgb(7, 8, 9);
    let frame = d.paint(&l, &mut pixels).unwrap().unwrap();
    let image = submission(&d, frame);
    let result = d.send_update(
        Some(image.clone()),
        &mut [0; 2048],
        || 1,
        |bytes, serial| {
            let (f, p) = seat::SubmitPointer::decode(bytes).unwrap().parts();
            assert_eq!(f, image);
            assert_eq!(serial, Some(p.serial));
            Err(Error::ShouldWait)
        },
    );
    assert_eq!(result, Err(Error::ShouldWait));
    assert_eq!(d.pointer_deadline(), u64::MAX);
    assert_eq!(d.next_slot(), Some(1));
}

#[test]
fn blocked_offers_retry_the_latest_desired_state_without_spinning() {
    let l = screen();
    let mut d = desktop(&l);
    let mut pixels = vec![0; 160 * 91];
    let f = submit(&mut d, &l, 0, &mut pixels);
    d.direct_done(f).unwrap();
    flush_pointer(&mut d, || 10, |_| Err(Error::ShouldWait)).unwrap();
    let retry = d.pointer_deadline();
    assert!(retry > 10);
    d.seat_input(&l, &batch(1, &[(REL, 0, 3)]));
    flush_pointer(&mut d, || retry - 1, |_| panic!()).unwrap();
    flush_pointer(&mut d, || retry, |_| Err(Error::NoMemory)).unwrap();
    assert!(d.pointer_deadline() > retry);
    let p = sent(&mut d).unwrap();
    assert_eq!((p.serial, p.x), (1, 81));
    assert_eq!(d.pointer_deadline(), u64::MAX);
    d.pointer_done(&done(&p, true)).unwrap();
    d.seat_input(&l, &batch(1, &[(REL, 0, -6)]));
    flush_pointer(&mut d, || 100, |_| Err(Error::NoMemory)).unwrap();
    assert_eq!(
        flush_pointer(&mut d, || 2_000_000_100, |_| Err(Error::ShouldWait)),
        Err(Error::TimedOut)
    );
    d.state(state(2, false)).unwrap();
    assert_eq!(d.pointer_deadline(), u64::MAX);
}

#[test]
fn hover_routes_to_presented_clients_and_drag_still_submits_geometry() {
    let l = AttachedDesktop {
        width: 1024,
        height: 690,
        stride: 1024,
        ..layout()
    };
    let mut d = desktop(&l);
    d.publish(
        &l,
        state::Image {
            surface: 9,
            commit: 1,
            geometry: state::Geometry::new((1024, 690), 480, 300).unwrap(),
        },
        "Window",
        vec![0; 480 * 300],
    )
    .unwrap();
    d.pointer.peers.insert(9);
    let mut pixels = vec![0; 1024 * 690];
    let first = submit(&mut d, &l, 0, &mut pixels);
    d.direct_done(first).unwrap();
    let pending = sent(&mut d).unwrap();
    d.follow();
    let routes = d.seat_input(&l, &batch(1, &[(REL, 1, 16)]));
    assert!(matches!(routes[0].1.actions.as_slice(),
        [Action::Input(events)] if events[0].code == ENTER));
    assert!(d.paint(&l, &mut pixels).unwrap().is_none());
    d.seat_input(
        &l,
        &batch(1, &[(REL, 1, -16), (BUTTON, 1, 1), (REL, 0, 50)]),
    );
    let second = submit(&mut d, &l, 0, &mut pixels);
    d.pointer_done(&done(&pending, true)).unwrap();
    assert!(!d.pointer_settled());
    assert_eq!(d.presented_window().unwrap().0.outer().x, 96);
    assert!(d.direct_done(second).unwrap());
    let (g, _, x, _, buttons) = d.presented_window().unwrap();
    assert_eq!((g.outer().x, x, buttons), (146, 340, 0));
    let moved = sent(&mut d).unwrap();
    d.pointer_done(&done(&moved, true)).unwrap();
    let (g, _, x, _, buttons) = d.presented_window().unwrap();
    assert_eq!((g.outer().x, x, buttons), (146, 390, 1));
    assert!(d.pointer_settled());
    d.remove_surface(9);
    assert!(!d.pointer_settled(), "dirty geometry needs a frame");
}

#[cfg(feature = "desktop-tests")]
#[test]
fn forced_frames_and_mixed_workload_have_distinct_real_completion_counts() {
    let l = screen();
    let mut d = desktop(&l);
    let mut pixels = vec![0; 160 * 91];
    let first = submit(&mut d, &l, 0, &mut pixels);
    d.direct_done(first).unwrap();
    let p = sent(&mut d).unwrap();
    d.pointer_done(&done(&p, true)).unwrap();
    // Scale the fixture down for the host, keeping the real update order.
    d.fixture = vec![0x010203; 10 * 10];
    let mut frames = 0;
    for i in 0..workload::SAMPLES {
        let u = workload::update(i);
        d.seat_input(&l, &batch(1, &[(REL, 0, if i % 2 == 0 { 8 } else { -8 })]));
        d.force_full = u.full;
        d.set_fixture((u.size.0 != 0).then_some(Rect {
            x: 2,
            y: 3,
            w: 10,
            h: 10,
        }));
        if u.full || u.size.0 != 0 {
            d.fixture_changed();
        }
        let p = if let Some(f) = d.paint(&l, &mut pixels).unwrap() {
            assert_eq!(f.damage.rects[0].w, if u.full { l.width } else { 10 });
            let frame = d.frames.lookup(f.submission).unwrap();
            let image = submission(&d, f);
            let mut cursor = None;
            d.send_update(
                Some(image.clone()),
                &mut [0; 2048],
                || 1,
                |bytes, serial| {
                    let (submitted, pointer) = seat::SubmitPointer::decode(bytes).unwrap().parts();
                    assert_eq!(submitted, image);
                    assert_eq!(serial, Some(pointer.serial));
                    cursor = Some(pointer);
                    Ok(())
                },
            )
            .unwrap();
            let p = cursor.unwrap();
            if i % 2 == 0 {
                d.pointer_done(&done(&p, true)).unwrap();
                assert_eq!(d.next_slot(), Some(1));
            }
            d.direct_done(frame).unwrap();
            frames += 1;
            (i % 2 != 0).then_some(p)
        } else {
            Some(sent(&mut d).unwrap())
        };
        if let Some(p) = p {
            d.pointer_done(&done(&p, true)).unwrap();
        }
        assert!(d.pointer_settled());
        assert!(d.paint(&l, &mut pixels).unwrap().is_none());
    }
    assert_eq!(frames, 700);
    assert_eq!(d.next_slot(), Some(0));
}

#[test]
fn a_cursor_plane_move_is_no_change_for_the_frame_pace() {
    let l = screen();
    let mut d = desktop(&l);
    let mut pixels = vec![123; 160 * 91];
    let first = submit(&mut d, &l, 0, &mut pixels);
    assert!(d.direct_done(first).unwrap());
    let p = sent(&mut d).unwrap();
    d.pointer_done(&done(&p, true)).unwrap();
    for dx in [-16, 20, 2] {
        d.seat_input(&l, &batch(1, &[(REL, 0, dx)]));
        assert!(!d.changed(&l), "the plane moves the cursor, not a frame");
        assert!(d.paint(&l, &mut pixels).unwrap().is_none());
    }
}
