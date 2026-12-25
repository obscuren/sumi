use super::*;
use sumi_glyphs::GlyphCache;

#[test]
fn recovery_log_preserves_an_active_consent_review() {
    let mut s = start();
    s.review(review(), (9, 18)).unwrap();
    assert_eq!(s.show_recovery_log(7), BUSY);
    assert!(s.reviewing());
    assert_eq!(s.front(), DESKTOP);
    assert!(!s.desktop_state().unwrap().enabled);
}

#[test]
fn closing_review_during_upload_drops_only_the_old_callers_answer() {
    for reuse in [false, true] {
        for decided in [false, true] {
            let mut s = start();
            s.review(review(), (9, 18)).unwrap();
            s.take();
            if decided {
                s.end_review(Choice::Once);
            }
            // No act() between the old caller's decision, its close,
            // and the new caller's request. Both may use the same token.
            s.review_caller_gone();
            let mut next = review();
            next.token.number += u64::from(!reuse);
            let token = next.token;
            s.review(next, (9, 18)).unwrap();
            assert!(s.reviewing());
            assert_eq!(s.interaction_deadline(80, Some(40)), 40);
            let pending = s.take();
            assert!(pending.contains(&Action::Clear));
            assert!(!pending.iter().any(|a| matches!(a, Action::Consent { .. })));
            s.end_review(Choice::Deny);
            let answers: Vec<_> = s
                .take()
                .into_iter()
                .filter(|a| matches!(a, Action::Consent { .. }))
                .collect();
            assert_eq!(
                answers,
                [Action::Consent {
                    token,
                    choice: Choice::Deny
                }]
            );
        }
    }
}

#[test]
fn f6_owns_the_final_row_until_protected_input_or_console_switch() {
    let mut s = start();
    assert!(s.row_hidden());
    s.review(review(), (9, 18)).unwrap();
    assert!(!s.row_hidden());
    assert!(s.take().contains(&Action::Row));
    assert!(!s.desktop_state().unwrap().enabled);
    s.cancel_review();
    assert!(s.row_hidden());
    assert!(!s.take().contains(&Action::Row));
    assert!(s.desktop_state().unwrap().enabled);
    s.switch(1, 10);
    assert!(!s.row_hidden());
    assert!(s.take().contains(&Action::Row));
}
#[test]
fn single_file_page_never_offers_a_second_selection() {
    let mut s = start();
    let q = Pick {
        token: review().token,
        app: "Editor",
        first: "third",
        purpose: Purpose::Page {
            second: None,
            number: 2,
            count: 2,
        },
    };
    s.picker(q, (8, 16)).unwrap();
    let labels = s.review_view().unwrap().labels;
    assert!(labels.contains(&NEXT));
    assert!(!labels.contains(&OPEN[2]));
}
fn watch_request(operation: u8) -> ReviewWatch {
    ReviewWatch {
        session: 33,
        number: 4,
        watch: Watch {
            operation,
            generation: 2,
            owner: 7,
            target: 8,
        },
        requester: "org.sumi.reader".into(),
        destination: "org.sumi.editor".into(),
    }
}
fn watch_form(s: &mut State) {
    s.review_watch(55, watch_request(CAPTURE), (8, 16)).unwrap();
    assert!(s.watch().is_none());
    s.take();
    s.sent_state();
    s.review_view().unwrap().arm(5);
    s.has_been_read();
}
#[test]
fn permission_review_excludes_competing_clients_and_fences_seat_input() {
    use sumi_proto::window::watch::AUTOMATE;

    let mut s = start();
    s.require_visible_prompt();
    s.review_watch(55, watch_request(AUTOMATE), (8, 16))
        .unwrap();
    s.review_view().unwrap().arm(5);
    s.has_been_read();
    key(&mut s, 0x12, 1);
    key(&mut s, 0x12, 0);
    s.replacement_painted();
    assert!(s.replacement_displayed(11));
    let live = s.pending_state().unwrap();
    assert!(live.enabled);
    assert_eq!(live.watch, Some(watch_request(AUTOMATE).watch));
    s.sent_state();
    s.take();

    let send = |s: &mut State, time_ns, kind, code, value| {
        s.input(&InputEvent {
            time_ns,
            kind,
            code,
            value,
        });
    };
    send(&mut s, 12, input::BUTTON, 1, 1);
    assert_eq!(s.take_input().unwrap().epoch, live.epoch);
    send(&mut s, 13, input::REL, 0, 3);

    let mut request = review();
    request.token.number = 5;
    let token = request.token;
    s.review(request, (9, 18)).unwrap();
    let private = s.pending_state().unwrap();
    assert!(private.epoch > live.epoch && !private.enabled && private.watch.is_none());
    s.sent_state();
    assert!(s.take_input().is_none());

    assert_eq!(
        s.review_watch(56, watch_request(CAPTURE), (8, 16)),
        Err(BUSY)
    );
    assert_eq!(s.review(review(), (9, 18)), Err(BUSY));
    assert_eq!(
        s.picker(
            Pick {
                token: review().token,
                app: "Editor",
                first: "one.txt",
                purpose: Purpose::Replace,
            },
            (9, 18)
        ),
        Err(BUSY)
    );
    s.stop_owner(55);
    let form = s.review_view().unwrap();
    form.arm(20);
    let button = form.buttons[2];
    let dx = (button.x + 8) as i32 - form.x as i32;
    let dy = (button.y + 8) as i32 - form.y as i32;
    s.has_been_read();
    send(&mut s, 20, input::KEY, 0x12, 1);
    send(&mut s, 21, input::KEY, 0x12, 0);
    send(&mut s, 22, input::REL, 0, dx);
    send(&mut s, 23, input::REL, 1, dy);
    assert_eq!(s.review_view().unwrap().hit(), Some(Choice::Once));
    // The press belonged to the old desktop epoch.
    send(&mut s, 24, input::BUTTON, 1, 0);
    assert!(s.reviewing());
    assert!(s.pending_state().is_none());
    assert!(s.take_input().is_none());

    send(&mut s, 25, input::KEY, 7, 1);
    let answers: Vec<_> = s
        .take()
        .into_iter()
        .filter(|a| matches!(a, Action::Consent { .. }))
        .collect();
    assert_eq!(
        answers,
        [Action::Consent {
            token,
            choice: Choice::Deny
        }]
    );
    let restored = s.pending_state().unwrap();
    assert!(restored.epoch > private.epoch && restored.enabled && restored.watch.is_none());
    s.sent_state();
    send(&mut s, 26, input::REL, 0, 1);
    s.replacement_painted();
    send(&mut s, 27, input::REL, 0, 1);
    assert!(s.replacement_displayed(28));
    send(&mut s, 28, input::REL, 0, 1);
    send(&mut s, 29, input::KEY, 7, 0);
    assert!(s.take_input().is_none());
    send(&mut s, 30, input::REL, 0, 1);
    assert_eq!(s.take_input().unwrap().epoch, restored.epoch);
}
#[test]
fn denial_and_remember_never_start_capture() {
    let mut s = start();
    watch_form(&mut s);
    key(&mut s, 0x15, 1);
    assert!(s.reviewing());
    key(&mut s, 0x15, 0);
    key(&mut s, 7, 1);
    assert!(!s.reviewing());
    assert!(s.watch().is_none());
    assert!(s.row_hidden());
}
#[test]
fn trusted_stop_survives_without_any_shell() {
    let mut s = start();
    watch_form(&mut s);
    key(&mut s, 0x12, 1);
    assert_eq!(s.watch().unwrap().target, 8);
    assert!(s.take().contains(&Action::Row));
    assert!(!s.row_hidden());
    assert!(
        crate::status::row(&s, "", "")
            .left_text()
            .contains("Ctrl+Alt+Esc")
    );
    let epoch = s.pending_state().unwrap().epoch;
    s.sent_state();
    key(&mut s, 0x12, 0);
    for code in [0xe0, 0xe2, 0x29] {
        key(&mut s, code, 1)
    }
    assert!(s.watch().is_none());
    let revoked = s.pending_state().unwrap();
    assert!(revoked.epoch > epoch && revoked.watch.is_none());
    s.sent_state();
    for code in [0x29, 0xe2, 0xe0] {
        key(&mut s, code, 0)
    }
    assert!(s.take_input().is_none());
    s.received_frame(epoch);
    assert!(!s.row_hidden());
    s.received_frame(revoked.epoch);
    assert!(s.row_hidden());
}
#[test]
fn loss_of_seat_or_requester_withdraws_approval() {
    for reason in 0..4 {
        let mut s = start();
        watch_form(&mut s);
        key(&mut s, 0x12, 1);
        s.stop_owner(54);
        assert!(s.watch().is_some());
        match reason {
            0 => s.stop_owner(55),
            1 => s.device_lost(),
            2 => s.switch(1, 20),
            _ => s.review(review(), (8, 16)).unwrap(),
        }
        assert!(s.pending_state().unwrap().watch.is_none());
    }
}
/// The person closed it, so the next key is for the window.
#[test]
fn a_review_closed_by_a_click_costs_no_pause() {
    let mut s = start();
    s.review(review(), (9, 18)).unwrap();
    s.review_view().unwrap().arm(5);
    s.has_been_read();
    let c = s.consent.as_mut().unwrap();
    let cancel = c.buttons[0];
    (c.x, c.y) = (cancel.x + 1, cancel.y + 1);
    s.input(&event(input::BUTTON, 1, 1));
    s.input(&event(input::BUTTON, 1, 0));
    assert!(!s.reviewing());
    s.sent_state();
    key(&mut s, 4, 1);
    assert!(s.take_input().is_some());
}
/// A click closes the review, long after the last key and after a line lost a part. The
/// person can look at the line only from then on.
#[test]
fn the_wait_begins_with_the_click_that_closes_a_review() {
    const MS: u64 = 1_000_000;
    let at = |ms: u64, kind, code, value| InputEvent {
        time_ns: ms * MS,
        ..event(kind, code, value)
    };
    for (lost, after, counts) in [
        (true, 60, false),
        (true, 499, false),
        (true, 500, true),
        (false, 60, true),
    ] {
        let mut s = start();
        if lost {
            s.device_closed(true, 1000 * MS);
        }
        s.review(review(), (9, 18)).unwrap();
        s.review_view().unwrap().arm(1100 * MS);
        let c = s.consent.as_mut().unwrap();
        let cancel = c.buttons[0];
        (c.x, c.y) = (cancel.x + 1, cancel.y + 1);
        s.input(&at(2990, input::BUTTON, 1, 1));
        s.input(&at(3000, input::BUTTON, 1, 0));
        assert!(!s.reviewing());
        s.sent_state();
        s.input(&at(3000 + after, input::KEY, 4, 1));
        assert_eq!(s.take_input().is_some(), counts, "{lost} {after}");
    }
}
/// The end of a watch throws away what waits for the compositor. If the person ended it, that
/// is no surprise. If the one that watches went away, the rest of the line must not run.
#[test]
fn a_watch_that_ends_by_itself_while_keys_wait_ends_with_a_pause() {
    const MS: u64 = 1_000_000;
    let type_at = |s: &mut State, at: u64, code| {
        for value in [1, 0] {
            s.input(&InputEvent {
                time_ns: at * MS,
                ..event(input::KEY, code, value)
            });
        }
    };
    // Whether a key waits, whether the person ends it, and whether Return then counts.
    for (waits, by_person, counts) in [
        (true, false, false),
        (false, false, true),
        (true, true, true),
    ] {
        let mut s = start();
        watch_form(&mut s);
        key(&mut s, 0x12, 1);
        key(&mut s, 0x12, 0);
        s.pending_state().unwrap();
        s.sent_state();
        s.take();
        type_at(&mut s, 1000, 4);
        if !waits {
            s.take_input().unwrap();
        }
        if by_person {
            for (code, value) in [
                (0xe0, 1),
                (0xe2, 1),
                (0x29, 1),
                (0x29, 0),
                (0xe2, 0),
                (0xe0, 0),
            ] {
                s.input(&InputEvent {
                    time_ns: 1001 * MS,
                    ..event(input::KEY, code, value)
                });
            }
        } else {
            s.clock(1900 * MS);
            s.stop_owner(55);
        }
        assert!(s.watch().is_none());
        let told = s
            .take()
            .iter()
            .any(|a| matches!(a, Action::Log(line) if line == "desktop input lost"));
        assert_eq!(told, waits);
        s.sent_state();
        type_at(&mut s, 1901, 0x28);
        assert_eq!(s.take_input().is_some(), counts);
        type_at(&mut s, 2401, 5);
        assert!(s.take_input().is_some());
    }
}
fn review() -> Review<'static> {
    Review {
        token: Token {
            session: 33,
            number: 4,
        },
        rights: GEOMETRY | OVERLAY,
        system: false,
        code: [1; 32],
        name: "Snow",
        id: "org.sumi.snow",
        explanation: "Follow the active window",
    }
}
fn start() -> State {
    let mut s = State::new(Config {
        width: 1280,
        height: 770,
        full_height: 800,
        crash_key: false,
        log_frames: false,
    });
    s.register_desktop().unwrap();
    s.switch(DESKTOP, 1);
    s.take();
    s.sent_state();
    s
}
fn event(kind: u16, code: u16, value: i32) -> InputEvent {
    InputEvent {
        kind,
        code,
        value,
        time_ns: 10,
    }
}
fn key(s: &mut State, code: u16, v: i32) {
    s.input(&event(input::KEY, code, v))
}
fn open(s: &mut State) {
    s.review(review(), (9, 18)).unwrap();
    s.take();
    s.sent_state();
    s.review_view().unwrap().arm(5);
    s.has_been_read();
}
#[test]
fn picker_uses_its_own_choices_and_cancels_on_seat_loss() {
    let mut s = start();
    let q = Pick {
        token: review().token,
        app: "org.sumi.notes",
        first: "one.txt",
        purpose: Purpose::Open { second: "two.txt" },
    };
    s.picker(q, (9, 18)).unwrap();
    s.review_view().unwrap().arm(5);
    s.has_been_read();
    key(&mut s, 0x15, 1);
    key(&mut s, 0x15, 0);
    assert!(s.reviewing());
    key(&mut s, 0x1f, 1);
    key(&mut s, 0x1f, 0);
    assert!(!s.reviewing());
    assert!(s.take().iter().any(|a| matches!(
        a,
        Action::Consent {
            choice: Choice::Remember,
            ..
        }
    )));
    s.picker(
        Pick {
            purpose: Purpose::Replace,
            ..q
        },
        (9, 18),
    )
    .unwrap();
    s.review_view().unwrap().arm(5);
    key(&mut s, 0x16, 1);
    key(&mut s, 0x16, 0);
    assert!(s.reviewing());
    s.switch(1, 11);
    assert!(s.take().iter().any(|a| matches!(
        a,
        Action::Consent {
            choice: Choice::Cancel,
            ..
        }
    )));
}
#[test]
fn review_owns_only_live_f6_and_fresh_presses() {
    let mut s = start();
    key(&mut s, 0x15, 1);
    s.review(review(), (9, 18)).unwrap();
    assert!(!s.desktop_state().unwrap().enabled);
    assert_eq!(s.review(review(), (9, 18)), Err(BUSY));
    key(&mut s, 7, 1);
    key(&mut s, 7, 0);
    assert!(s.reviewing());
    s.review_view().unwrap().arm(5);
    s.has_been_read();
    key(&mut s, 0x15, 2);
    key(&mut s, 0x15, 1);
    key(&mut s, 0x15, 0);
    assert!(s.reviewing());
    s.sent_state();
    assert!(s.take_input().is_none());
    key(&mut s, 0x15, 1);
    key(&mut s, 0x15, 0);
    assert!(!s.reviewing());
    assert!(s.pending_state().unwrap().enabled);
    s.sent_state();
    assert!(s.take_input().is_none());
    assert!(s.take().iter().any(|a| matches!(
        a,
        Action::Consent {
            choice: Choice::Remember,
            ..
        }
    )));
}
#[test]
fn loss_switch_and_disconnect_cancel_and_do_not_replay() {
    for case in 0..3 {
        let mut s = start();
        open(&mut s);
        match case {
            0 => s.switch(1, 11),
            1 => s.disconnected(),
            _ => s.retire_desktop(),
        }
        assert!(!s.reviewing());
        assert_eq!(
            s.take()
                .iter()
                .filter(|a| matches!(
                    a,
                    Action::Consent {
                        choice: Choice::Cancel,
                        ..
                    }
                ))
                .count(),
            1
        );
        s.cancel_review();
        assert!(s.take().is_empty());
    }
}
#[test]
fn no_permission_on_release_of_a_button_held_before_review() {
    let mut s = start();
    s.input(&event(input::BUTTON, 1, 1));
    open(&mut s);
    let b = s.consent.as_ref().unwrap().buttons[2];
    s.input(&event(input::REL, 0, (b.x + 8) as i32 - 640));
    let start = s.consent.as_ref().unwrap().y;
    s.input(&event(input::REL, 1, (b.y + 8) as i32 - start as i32));
    s.input(&event(input::BUTTON, 1, 0));
    assert!(s.reviewing());
    s.input(&event(input::BUTTON, 1, 1));
    s.input(&event(input::BUTTON, 1, 0));
    assert!(s.take().iter().any(|a| matches!(
        a,
        Action::Consent {
            choice: Choice::Once,
            ..
        }
    )));
    s.sent_state();
    assert!(s.take_input().is_none());
}
#[test]
fn no_input_or_partial_paint_on_an_unusable_output() {
    let mut s = start();
    assert!(s.review(review(), (24, 30)).is_err());
    assert!(s.desktop_state().unwrap().enabled);
    s.switch(1, 1);
    assert_eq!(s.review(review(), (8, 16)), Err(BUSY));
}
#[test]
fn permission_screen_keeps_trusted_row_and_pitch_untouched() {
    let mut s = start();
    let cache = GlyphCache::new(
        crate::status::FONT,
        sumi_style::FONT_MONO_PX,
        sumi_blit::Format {
            red_shift: 16,
            green_shift: 8,
            blue_shift: 0,
        },
    );
    s.review(review(), cache.cell_size()).unwrap();
    let mut fb = vec![0xaaaa_aaaa; 1300 * 800];
    assert!(s.review_view().unwrap().draw(
        &mut Text::default(),
        cache.format(),
        &mut fb,
        1300,
        (1280, 800)
    ));
    assert!(fb.iter().any(|p| *p != 0xaaaa_aaaa));
    // V03-4: the pointer is the desktop's arrow, ink with paper edges, not a crosshair.
    let (x, y) = s.review_view().unwrap().pointer();
    let at = |dx: u32, dy: u32| fb[(y + dy) as usize * 1300 + (x + dx) as usize];
    let ink = cache.format().pixel(INK.0, INK.1, INK.2);
    let paper = cache.format().pixel(PAPER.0, PAPER.1, PAPER.2);
    assert_eq!(
        (at(0, 0), at(1, 1), at(1, 3), at(2, 3)),
        (paper, paper, ink, ink)
    );
    for (y, r) in fb.chunks(1300).enumerate() {
        assert!(
            r[if y >= 770 { 0 } else { 1280 }..]
                .iter()
                .all(|p| *p == 0xaaaa_aaaa)
        )
    }
}

/// V03-4: at the pointer's bottom-right limit the arrow stays inside the sheet's frame, so
/// it leaves no trail on the background and never reaches the trusted row.
#[test]
fn consent_arrow_stays_inside_the_frame() {
    let mut s = start();
    let cache = GlyphCache::new(
        crate::status::FONT,
        sumi_style::FONT_MONO_PX,
        sumi_blit::Format {
            red_shift: 16,
            green_shift: 8,
            blue_shift: 0,
        },
    );
    s.review(review(), cache.cell_size()).unwrap();
    let c = s.review_view().unwrap();
    let f = c.frame;
    (c.x, c.y) = (f.x + f.w - 8, f.y + f.h - 8);
    let mut fb = vec![0xaaaa_aaaa; 1300 * 800];
    assert!(c.draw(
        &mut Text::default(),
        cache.format(),
        &mut fb,
        1300,
        (1280, 800)
    ));
    for (y, r) in fb.chunks(1300).enumerate() {
        for (x, p) in r.iter().enumerate() {
            let inside =
                (f.x..f.x + f.w).contains(&(x as u32)) && (f.y..f.y + f.h).contains(&(y as u32));
            assert!(
                inside || *p == 0xaaaa_aaaa,
                "drawn outside the frame at ({x}, {y})"
            );
        }
    }
}

#[test]
fn login_admin_and_lock_exclude_competing_reviews_and_stale_shortcuts() {
    use crate::keys::usage::{ENTER, LEFT_CTRL};
    use sumi_proto::screen::login::{CAP, Kind, Message};
    use sumi_proto::window::watch::AUTOMATE;

    fn press(s: &mut State, time_ns: u64, code: u16) {
        for value in [1, 0] {
            s.input(&InputEvent {
                time_ns,
                ..event(input::KEY, code, value)
            });
        }
    }

    fn compete(s: &mut State, time_ns: u64) {
        let private = s.desktop_state().unwrap();
        assert!(private.foreground && !private.enabled && private.watch.is_none());
        s.sent_state();
        assert_eq!(s.review(review(), (9, 18)), Err(BUSY)); // Includes OVERLAY.
        for op in [CAPTURE, AUTOMATE] {
            assert_eq!(s.review_watch(56, watch_request(op), (8, 16)), Err(BUSY));
        }
        assert!(!s.reviewing());
        assert!(s.pending_state().is_none());
        // Ctrl+V must neither paste into the form nor reach the desktop.
        for (code, value) in [(LEFT_CTRL, 1), (0x19, 1), (0x19, 0), (LEFT_CTRL, 0)] {
            s.input(&InputEvent {
                time_ns,
                ..event(input::KEY, code, value)
            });
        }
        assert!(s.take_input().is_none());
    }

    let mut s = start();
    s.require_login();
    assert!(s.login_reply(Message::signal(Kind::Ready, 0)).unwrap());
    s.require_visible_prompt();
    s.login_painted();
    compete(&mut s, 1);
    for code in [4, ENTER, 5, ENTER] {
        press(&mut s, 1, code);
    }
    let mut buf = [0; CAP];
    let len = s.login_message(&mut buf).unwrap().unwrap();
    assert_eq!(Message::decode(&buf[..len], 0).unwrap().name, "a");
    let mut accepted = Message::signal(Kind::Accepted, 1);
    accepted.name = "a";
    accepted.ticket = [1; 16];
    assert!(s.login_reply(accepted).unwrap());
    s.replacement_painted();
    assert!(s.replacement_displayed(2));

    watch_form(&mut s);
    s.end_review(Choice::Once);
    s.replacement_painted();
    assert!(s.replacement_displayed(6));
    let live = s.pending_state().unwrap();
    assert!(live.enabled && live.watch.is_some());
    s.sent_state();
    key(&mut s, 4, 1); // Still queued when the administrator takes the seat.
    let ask = Asked {
        program: "session 1".into(),
        user: "a".into(),
        action: "list processes".into(),
    };
    assert_eq!(s.prompt(9, &[1; 16], ask), OK);
    assert!(s.desktop_state().unwrap().epoch > live.epoch);
    assert!(s.prompt_displayed(9, 10));
    key(&mut s, 4, 0);
    press(&mut s, 10, ENTER); // Timestamp equals the acknowledgement.
    compete(&mut s, 11);
    assert_eq!(s.shown_box(DESKTOP).unwrap().typed, 0);

    assert!(
        s.login_reply(Message::signal(Kind::RequestLock, 1))
            .unwrap()
    );
    assert!(s.shown_box(DESKTOP).is_none());
    assert!(!s.prompt_displayed(9, 11));
    compete(&mut s, 11);
    s.login_message(&mut buf).unwrap().unwrap();
    assert!(s.login_reply(Message::signal(Kind::Locked, 2)).unwrap());
    s.replacement_painted();
    assert!(s.replacement_displayed(12));
    let phase = s.form().unwrap().phase;
    s.login_drawn();
    assert!(s.login_displayed(phase, 12));
    s.has_been_read();
    press(&mut s, 12, 5);
    compete(&mut s, 13);
    press(&mut s, 14, 5);
    assert_eq!(s.form().unwrap().dots, 1);
    assert!(s.take_input().is_none());
}

/// V13-4: the sheet is framed like the admin box (outline, title bar with the seal and its
/// heading), its buttons raised, the one under the pointer ringed and pressed; what the
/// request names is in Mono, which fits the cells the request was checked in, so an app ID
/// is never cut.
#[test]
fn the_sheet_is_a_framed_dialog() {
    use sumi_style::{FACE, FACE_PRESSED, OUTLINE, SEAL, TITLE_ACTIVE};
    let format = sumi_blit::Format {
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };
    let cache = GlyphCache::new(crate::status::FONT, sumi_style::FONT_MONO_PX, format);
    let (cw, _) = cache.cell_size();
    for n in [1, 20, 66] {
        let mono = crate::paint::measure(&"M".repeat(n), MONO);
        assert!(mono <= n as u32 * cw, "{n}: {mono} > {}", n as u32 * cw);
    }
    let mut s = start();
    s.review(review(), cache.cell_size()).unwrap();
    let px = |c: sumi_style::Rgb| format.pixel(c.0, c.1, c.2);
    let c = s.review_view().unwrap();
    assert!(c.lines.iter().any(|(_, k)| *k == Value));
    let f = c.frame;
    let b = c.buttons[2];
    (c.x, c.y) = (b.x + 30, b.y + 4);
    let mut fb = vec![0xaaaa_aaaa; 1300 * 800];
    assert!(c.draw(&mut Text::default(), format, &mut fb, 1300, (1280, 800)));
    let at = |x: u32, y: u32| fb[y as usize * 1300 + x as usize];
    assert_eq!(at(f.x, f.y), px(OUTLINE));
    assert_eq!(at(f.x + 6, f.y + 6), px(TITLE_ACTIVE));
    assert_eq!(at(f.x + 15, f.y + 15), px(SEAL));
    assert_eq!(at(b.x - 1, b.y + 5), px(OUTLINE), "hovered: ringed");
    assert_eq!(at(b.x + 3, b.y + b.h - 4), px(FACE_PRESSED));
    let other = c.buttons[0];
    assert_eq!(
        at(other.x - 1, other.y + 5),
        px(FACE),
        "not hovered: no ring"
    );
    assert!(!c.draw(&mut Text::default(), format, &mut fb, 1300, (1280, 800)));
    s.backdrop_painted();
    let c = s.review_view().unwrap();
    assert!(c.draw(&mut Text::default(), format, &mut fb, 1300, (1280, 800)));
    // No page to draw on: nothing drawn, and the sheet still owed.
    s.backdrop_painted();
    let c = s.review_view().unwrap();
    assert!(!c.draw(&mut Text::default(), format, &mut [0; 4], 1300, (1280, 800)));
    assert!(c.draw(&mut Text::default(), format, &mut fb, 1300, (1280, 800)));
}

/// The guest's missing sheet (K1b): with direct scanout the GPU's blank comes before the
/// review's queued `Clear` is carried out, so `dispd` paints the backdrop and the sheet, and
/// then the backdrop again for the `Clear`. Every backdrop paint owes the sheet a repaint
/// (`backdrop_painted`), so the sheet's frame is on the screen after the last one: its
/// outline, title bar and seal, and its buttons, over the frozen backdrop inside the rim.
#[test]
fn the_sheet_survives_a_second_backdrop() {
    use sumi_style::{DESK, FACE, OUTLINE, SEAL, TITLE_ACTIVE};
    let format = sumi_blit::Format {
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };
    let px = |c: sumi_style::Rgb| format.pixel(c.0, c.1, c.2);
    let cache = GlyphCache::new(crate::status::FONT, sumi_style::FONT_MONO_PX, format);
    let (w, h) = (1280u32, 800u32);
    let mut s = start();
    s.review(review(), cache.cell_size()).unwrap();
    assert!(s.take().contains(&Action::Clear));
    assert!(s.rimmed() && s.desktop_dialog());
    let mut fb = vec![0u32; (w * h) as usize];
    let mut text = Text::default();
    let frozen = crate::dialog::Frozen::default();
    let paint_backdrop = |s: &mut State, fb: &mut [u32]| {
        frozen.paint(fb, w as usize, format, (w, h));
        crate::dialog::rim(fb, w as usize, format, w, h, 0..h);
        s.backdrop_painted();
    };
    // The blank's repaint: backdrop, then the sheet.
    paint_backdrop(&mut s, &mut fb);
    let size = (w, h);
    assert!(
        s.review_view()
            .unwrap()
            .draw(&mut text, format, &mut fb, w as usize, size)
    );
    // The queued `Clear`: the backdrop again, then `draw_review` at the end of the pass.
    paint_backdrop(&mut s, &mut fb);
    let c = s.review_view().unwrap();
    assert!(
        c.draw(&mut text, format, &mut fb, w as usize, size),
        "the sheet is owed"
    );
    let (f, b) = (c.frame, c.buttons[0]);
    let at = |x: u32, y: u32| fb[(y * w + x) as usize];
    assert_eq!(at(f.x, f.y), px(OUTLINE));
    assert_eq!(at(f.x + 6, f.y + 6), px(TITLE_ACTIVE));
    assert_eq!(at(f.x + 15, f.y + 15), px(SEAL));
    assert_eq!(at(b.x + 3, b.y + 3), px(FACE), "a button");
    assert_eq!(at(f.x / 2, f.y / 2), px(DESK), "the backdrop around it");
    assert_eq!(at(1, 1), px(SEAL), "the rim");
}

/// Phase 9.11 K1e (D8): by default the status row is the bottom band and a dialog's area the
/// rows above it, as before. With `dialog_row = top` the row is the top band only while a
/// dialog holds F6 in front (the sheet, then an admin box), and the bottom band again once
/// it closes or a console is in front. Drawn as the program draws them (the row, then the
/// sheet or the box into the area's rows), neither dialog touches the row's band, and each
/// lies inside the area.
#[test]
fn the_row_moves_to_the_top_only_while_an_f6_dialog_is_up() {
    use crate::dialog::{Bands, bands, row_on_top};
    let format = sumi_blit::Format {
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };
    let mut cache = GlyphCache::new(crate::status::FONT, sumi_style::FONT_MONO_PX, format);
    let (w, h, full) = (1280u32, 770u32, 800u32);
    assert_eq!(
        bands(false, h, full),
        Bands {
            row: 770..800,
            area: 0..770
        }
    );
    assert_eq!(
        bands(true, h, full),
        Bands {
            row: 0..30,
            area: 30..800
        }
    );
    let band = |fb: &[u32], rows: &std::ops::Range<u32>| {
        fb[(rows.start * w) as usize..(rows.end * w) as usize].to_vec()
    };
    for setting in [false, true] {
        let mut s = start();
        assert!(!row_on_top(setting, &s), "no dialog");
        s.review(review(), cache.cell_size()).unwrap();
        s.take();
        let top = row_on_top(setting, &s);
        assert_eq!(top, setting, "the sheet is up");
        let b = bands(top, h, full);
        let mut fb = vec![0x0102_0304u32; (w * full) as usize];
        let row = crate::status::row(&s, "sumi", "Sun 20 Dec 12:00");
        crate::status::draw(&row, &mut cache, &mut fb, w as usize, w, b.row.start);
        let drawn = band(&fb, &b.row);
        assert!(drawn.iter().any(|&p| p != 0x0102_0304), "the row is drawn");
        // The sheet, as `draw_review` places it.
        let off = if top { full - h } else { 0 };
        let c = s.review_view().unwrap();
        assert!(c.draw(
            &mut Text::default(),
            format,
            &mut fb[(off * w) as usize..],
            w as usize,
            (w, full - off)
        ));
        let f = c.frame;
        assert!(f.y + off >= b.area.start && f.y + off + f.h <= b.area.end);
        assert_eq!(band(&fb, &b.row), drawn, "the sheet keeps clear of the row");
        // An admin box, as `draw_box` places it.
        s.cancel_review();
        s.take();
        assert!(
            !row_on_top(setting, &s),
            "closed: the row is at the bottom again"
        );
        assert_eq!(
            s.prompt(
                5,
                &[0; 16],
                crate::state::Asked {
                    program: "session 1".into(),
                    user: "test".into(),
                    action: "restart this computer now".into(),
                }
            ),
            sumi_proto::OK
        );
        s.take();
        assert_eq!(row_on_top(setting, &s), setting, "the box is up");
        let mut fb = vec![0x0102_0304u32; (w * full) as usize];
        crate::status::draw(&row, &mut cache, &mut fb, w as usize, w, b.row.start);
        let view = s.shown_box(DESKTOP).unwrap();
        crate::adminbox::draw(
            &view,
            &mut Text::default(),
            format,
            &mut fb[(b.area.start * w) as usize..],
            w as usize,
            w,
            b.area.end - b.area.start,
        );
        assert_eq!(band(&fb, &b.row), drawn, "the box keeps clear of the row");
        assert!(
            band(&fb, &b.area).iter().any(|&p| p != 0x0102_0304),
            "the box is in the area"
        );
        // A console in front: the row is the bottom band there.
        s.switch(1, 20);
        s.take();
        assert!(!row_on_top(setting, &s));
    }
}

/// Phase 9.11 K1e: whatever `dialog_row` says, closing the last F6 box and ending the consent
/// sheet each repaint the whole output (`Action::Clear`) and leave no row at the top, so the
/// band a top row took is never left behind.
#[test]
fn closing_the_last_f6_dialog_repaints_the_whole_output() {
    use crate::dialog::row_on_top;
    for setting in [false, true] {
        let mut s = start();
        s.review(review(), (9, 18)).unwrap();
        s.take();
        assert_eq!(row_on_top(setting, &s), setting);
        s.cancel_review();
        let a = s.take();
        assert!(a.contains(&Action::Clear), "sheet ended: {a:?}");
        assert!(!row_on_top(setting, &s) && !s.rimmed());
        for answer in [false, true] {
            assert_eq!(
                s.prompt(
                    6,
                    &[0; 16],
                    crate::state::Asked {
                        program: "session 1".into(),
                        user: "test".into(),
                        action: "list every process".into(),
                    }
                ),
                sumi_proto::OK
            );
            s.take();
            assert_eq!(row_on_top(setting, &s), setting);
            // Esc cancels; Enter answers (an empty password).
            let code = if answer { 0x28 } else { 0x29 };
            s.has_been_read();
            s.input(&event(input::KEY, code, 1));
            let a = s.take();
            assert!(a.contains(&Action::Clear), "box closed: {a:?}");
            assert!(!row_on_top(setting, &s) && !s.rimmed());
            s.input(&event(input::KEY, code, 0));
            s.take();
        }
    }
}

/// The button may be on its way down for a window. What counts is when it went down, and
/// not when it came up. Keys have nothing to do with it.
#[test]
fn a_click_answers_a_review_that_was_seen_before_the_button_went_down() {
    const MS: u64 = 1_000_000;
    for (down, up, counts) in [
        (1002, 1003, false),
        (1499, 1500, false),
        (1499, 9000, false),
        (1500, 1501, true),
    ] {
        let mut s = start();
        s.review(review(), (9, 18)).unwrap();
        let form = s.review_view().unwrap();
        form.arm(1000 * MS);
        let (b, from) = (form.buttons[2], form.pointer());
        let mut send = |at: u64, kind, code, value| {
            s.input(&InputEvent {
                time_ns: at * MS,
                ..event(kind, code, value)
            })
        };
        send(1001, input::REL, 0, (b.x + 8) as i32 - from.0 as i32);
        send(1001, input::REL, 1, (b.y + 8) as i32 - from.1 as i32);
        send(down - 1, input::KEY, 4, 1);
        send(down, input::BUTTON, 1, 1);
        send(up, input::BUTTON, 1, 0);
        assert_eq!(!s.reviewing(), counts, "{down} to {up}");
        let answer = Action::Consent {
            token: review().token,
            choice: Choice::Once,
        };
        assert_eq!(s.take().contains(&answer), counts);
    }
}
