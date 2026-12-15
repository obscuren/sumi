//! The borrow cases (moved out of `state.rs`'s tests as they were, ruling K25).

use super::*;

const IDS: BorrowIds = BorrowIds {
    control: 501,
    input: 502,
};

fn req(width: u32, height: u32, aspect: u8) -> Borrow {
    Borrow {
        width,
        height,
        format: FORMAT_32,
        aspect,
    }
}

/// Every screen attached, screen 1 (in front) borrowed for a 320×200 picture through
/// [`IDS`]; the actions taken.
fn borrowed(log_frames: bool) -> State {
    let mut s = attached(log_frames);
    let (n, g) = s.plan_borrow(101, &req(320, 200, ASPECT_SQUARE)).unwrap();
    s.start_borrow(n, IDS, g);
    s.take();
    s
}

fn geometry(width: u32, height: u32, scale: (u32, u32), at: (u32, u32)) -> Geometry {
    Geometry {
        width,
        height,
        scale_x: scale.0,
        scale_y: scale.1,
        x: at.0,
        y: at.1,
    }
}

fn picture_rect(w: u32, h: u32) -> Rect {
    Rect { x: 0, y: 0, w, h }
}

/// Spec §9.4 at 1920×1200: 320×200 is ×6 edge to edge (offset (0, 0)), ×5 by ×6 with 4:3,
/// centred; native is ×1. While borrowed the row is not drawn (bars instead), keys and
/// the mouse go to the borrower and never to the console, the console's own damage is
/// answered and not copied, and a present is copied, cut to the picture, then
/// `Presented`.
#[test]
fn borrow_hides_row_and_scales() {
    let mut s = attached(true);
    assert_eq!(
        s.plan_borrow(101, &req(320, 200, ASPECT_SQUARE)),
        Ok((1, geometry(320, 200, (6, 6), (0, 0))))
    );
    assert_eq!(
        s.plan_borrow(103, &req(320, 200, ASPECT_4_3)),
        Ok((3, geometry(320, 200, (5, 6), (160, 0))))
    );
    assert_eq!(
        s.plan_borrow(102, &req(0, 0, ASPECT_SQUARE)),
        Ok((2, geometry(W, FULL_H, (1, 1), (0, 0))))
    );
    assert_eq!(
        s.plan_borrow(101, &req(640, 480, ASPECT_SQUARE)),
        Ok((1, geometry(640, 480, (2, 2), (320, 120))))
    );
    assert_eq!(s.plan_borrow(101, &req(4000, 10, 0)), Err(UNSUPPORTED));
    assert_eq!(s.plan_borrow(112, &req(320, 200, 0)), Err(UNSUPPORTED));
    assert_eq!(s.plan_borrow(999, &req(320, 200, 0)), Err(NOT_FOUND));

    // `A` is held on console 1 when the borrow starts: its release goes to the console.
    s.input(&key(0x04, 1));
    s.take();
    let (n, g) = s.plan_borrow(101, &req(320, 200, 0)).unwrap();
    s.start_borrow(n, IDS, g);
    assert_eq!(s.plan_borrow(101, &req(320, 200, 0)), Err(BUSY));
    assert!(s.row_hidden());
    let actions = s.take();
    assert!(actions.contains(&Action::Log("borrow on 1: 320x200 x 6,6".into())));
    assert!(actions.contains(&Action::Bars));
    assert!(!actions.contains(&Action::Row), "{actions:?}");
    assert_eq!(keys_to(&actions, 101), [(0x04, 0)]);
    s.input(&key(0x04, 0));
    assert!(
        keys_to(&s.take(), 502).is_empty(),
        "its press was not the borrower's"
    );
    // The row stays hidden.
    s.unseen(112, 4);
    assert_eq!(s.set_mark(&ticket(1), MARK_LOGIN), OK);
    assert!(!s.take().contains(&Action::Row));
    // Keys and the mouse: the borrower's (D7).
    chord(&mut s, &[usage::LEFT_SHIFT, 0x05]);
    s.input(&InputEvent {
        time_ns: 1,
        kind: input::REL,
        code: 0,
        value: 4,
    });
    let actions = s.take();
    assert_eq!(
        keys_to(&actions, 502),
        [
            (usage::LEFT_SHIFT, 1),
            (0x05, 1),
            (0x05, 0),
            (usage::LEFT_SHIFT, 0)
        ]
    );
    assert!(keys_to(&actions, 101).is_empty());
    assert!(!actions.iter().any(|a| matches!(
        a,
        Action::Send {
            conn: 101,
            event: Event::Input(_)
        }
    )));
    // The console's damage is answered, never copied over the picture.
    s.damage(101, &[s.whole()]);
    let actions = s.take();
    assert!(!actions.iter().any(|a| matches!(a, Action::Copy { .. })));
    assert!(!actions.iter().any(|a| matches!(a, Action::Check { .. })));
    assert!(sent(&actions, 101, &Event::Shown));
    // A present: copied (the whole picture), then `Presented`.
    s.present(501, 0, &[]);
    assert_eq!(
        s.take(),
        [
            Action::Present {
                control: 501,
                buffer: 0,
                rects: vec![picture_rect(320, 200)]
            },
            Action::Send {
                conn: 501,
                event: Event::Presented
            }
        ]
    );
    // Rectangles are cut to the picture; one wholly outside is dropped.
    let r = |x, y, w, h| Rect { x, y, w, h };
    s.present(501, 1, &[r(310, 190, 100, 100), r(320, 0, 5, 5)]);
    assert_eq!(
        s.take(),
        [
            Action::Present {
                control: 501,
                buffer: 1,
                rects: vec![r(310, 190, 10, 10)]
            },
            Action::Send {
                conn: 501,
                event: Event::Presented
            }
        ]
    );
    // A buffer past B, or a channel that is no borrow's: nothing.
    s.present(501, 2, &[]);
    s.present(502, 0, &[]);
    s.present(777, 0, &[]);
    assert_eq!(s.take(), vec![]);
}

/// Switching away sends `Lost` and stops the copies: no `Presented` while lost. Switching
/// back shows the bars and the buffer presented last, sends `Regained` and then the
/// `Presented` a present made meanwhile is owed; the row stays hidden. A borrow begun
/// behind is lost from the start.
#[test]
fn lost_stops_presented() {
    let mut s = borrowed(true);
    s.present(501, 0, &[]);
    s.take();
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x3B]);
    let actions = s.take();
    assert_eq!(s.front(), 2);
    assert!(sent(&actions, 501, &Event::Lost));
    assert!(sent(&actions, 101, &Event::Back));
    assert!(actions.contains(&Action::Row), "screen 2's row");
    assert!(!s.row_hidden());
    // Ctrl and Alt were pressed while 1 was the borrower's: their releases went to it.
    let mut keys = keys_to(&actions, 502);
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            (usage::LEFT_CTRL, 0),
            (usage::LEFT_CTRL, 1),
            (usage::LEFT_ALT, 0),
            (usage::LEFT_ALT, 1)
        ]
    );
    // Presents while lost: nothing copied, nothing answered; keys on 2 are 2's.
    s.present(501, 1, &[]);
    chord(&mut s, &[0x05]);
    let actions = s.take();
    assert!(!actions.iter().any(|a| matches!(a, Action::Present { .. })));
    assert!(!sent(&actions, 501, &Event::Presented));
    assert!(keys_to(&actions, 502).is_empty());
    assert_eq!(keys_to(&actions, 102), [(0x05, 1), (0x05, 0)]);
    // Back to 1.
    chord(&mut s, &[usage::LEFT_SUPER, 0x3A]);
    let actions = s.take();
    let at = |want: &Action| actions.iter().position(|a| a == want);
    let bars = at(&Action::Bars);
    let shown = at(&Action::Present {
        control: 501,
        buffer: 1,
        rects: vec![picture_rect(320, 200)],
    });
    let regained = at(&Action::Send {
        conn: 501,
        event: Event::Regained,
    });
    let presented = at(&Action::Send {
        conn: 501,
        event: Event::Presented,
    });
    assert!(
        bars.is_some() && bars < shown && shown < regained && regained < presented,
        "{actions:?}"
    );
    assert!(!actions.contains(&Action::Row));
    assert!(sent(&actions, 101, &Event::Front));
    assert!(s.row_hidden());
    // The console's answer to that `Front` is not checked: it is not what is shown.
    s.damage(101, &[s.whole()]);
    assert!(!s.take().iter().any(|a| matches!(a, Action::Check { .. })));
    // Presented again only for the next present.
    s.present(501, 0, &[]);
    let actions = s.take();
    assert_eq!(
        actions
            .iter()
            .filter(|a| matches!(
                a,
                Action::Send {
                    event: Event::Presented,
                    ..
                }
            ))
            .count(),
        1
    );
    // A borrow begun on a screen behind: `Lost` at once, no bars.
    let (n, g) = s.plan_borrow(103, &req(320, 200, 0)).unwrap();
    let ids = BorrowIds {
        control: 601,
        input: 602,
    };
    s.start_borrow(n, ids, g);
    let actions = s.take();
    assert!(sent(&actions, 601, &Event::Lost));
    assert!(!actions.contains(&Action::Bars));
}

/// Ending is one path (invariant D11): a closed channel ends the borrow, and in front the
/// console's own buffer is copied whole, the row drawn and the console sent `Front`, whose
/// whole-screen answer is checked. Ctrl+Alt+Backspace ends it the same way and tells the
/// console (`TakeBack`); it never reaches the borrower or the console. The console asking,
/// or going away, ends it too.
#[test]
fn channel_close_restores_console() {
    let mut s = borrowed(true);
    s.present(501, 0, &[]);
    s.take();
    s.borrow_closed(502);
    let actions = s.take();
    let whole = s.whole();
    assert_eq!(
        actions,
        [
            Action::Log("borrow on 1 ended (channels closed)".into()),
            Action::EndBorrow { control: 501 },
            Action::Copy {
                screen: 1,
                rects: vec![whole]
            },
            Action::Row,
            Action::Send {
                conn: 101,
                event: Event::Front
            }
        ]
    );
    assert!(!s.row_hidden());
    s.damage(101, &[whole]);
    let actions = s.take();
    assert!(
        actions.contains(&Action::Check { screen: 1 }),
        "{actions:?}"
    );
    // The ended borrow's channels and presents change nothing; keys are the console's.
    s.borrow_closed(501);
    s.present(501, 0, &[]);
    assert_eq!(s.take(), vec![]);
    chord(&mut s, &[0x05]);
    assert_eq!(keys_to(&s.take(), 101), [(0x05, 1), (0x05, 0)]);

    // Ctrl+Alt+Backspace.
    let ids = BorrowIds {
        control: 601,
        input: 602,
    };
    let (n, g) = s.plan_borrow(101, &req(320, 200, 0)).unwrap();
    s.start_borrow(n, ids, g);
    s.take();
    chord(
        &mut s,
        &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::BACKSPACE],
    );
    let actions = s.take();
    assert!(actions.contains(&Action::Log("borrow on 1 ended (taken back)".into())));
    assert!(actions.contains(&Action::EndBorrow { control: 601 }));
    assert!(sent(&actions, 101, &Event::TakeBack));
    assert!(sent(&actions, 101, &Event::Front));
    assert!(actions.contains(&Action::Row));
    assert!(
        keys_to(&actions, 602)
            .iter()
            .all(|&(code, _)| code != usage::BACKSPACE)
    );
    assert!(keys_to(&actions, 101).is_empty(), "{actions:?}");
    // With nothing borrowed it does nothing.
    chord(
        &mut s,
        &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::BACKSPACE],
    );
    let actions = s.take();
    assert!(!sent(&actions, 101, &Event::TakeBack));
    assert!(
        keys_to(&actions, 101)
            .iter()
            .all(|&(code, _)| code != usage::BACKSPACE)
    );

    // The console ends a borrow made for it; a borrow behind ends without a restore.
    let (n, g) = s.plan_borrow(102, &req(320, 200, 0)).unwrap();
    s.start_borrow(n, ids, g);
    s.take();
    s.screen_ends_borrow(102);
    let actions = s.take();
    assert_eq!(
        actions,
        [
            Action::Log("borrow on 2 ended (ended by the console)".into()),
            Action::EndBorrow { control: 601 }
        ]
    );
    // The console gone: its borrow ends with it, and the screen is cleared.
    let (n, g) = s.plan_borrow(101, &req(320, 200, 0)).unwrap();
    s.start_borrow(n, ids, g);
    s.take();
    s.detach(101);
    let actions = s.take();
    assert!(actions.contains(&Action::EndBorrow { control: 601 }));
    assert!(actions.contains(&Action::Clear));
    assert!(actions.contains(&Action::Row));
    assert!(!actions.iter().any(|a| matches!(a, Action::Copy { .. })));
}

/// Review I1: presents coalesce. However many a borrower sends in one pass (here 64, each
/// of 64 whole-picture rectangles), one copy is made, of the latest buffer, the whole
/// picture once, after everything else in the pass; each is answered `Presented` after it.
/// A take-back or a switch in the same pass wins: no copy at all.
#[test]
fn presents_coalesce_and_never_delay_the_keys() {
    let mut s = borrowed(true);
    let whole = picture_rect(320, 200);
    let many = vec![whole; MAX_RECTS];
    for i in 0..64u8 {
        s.present(501, i % 2, &many);
    }
    let actions = s.take();
    let presents: Vec<&Action> = actions
        .iter()
        .filter(|a| matches!(a, Action::Present { .. }))
        .collect();
    assert_eq!(
        presents,
        [&Action::Present {
            control: 501,
            buffer: 1,
            rects: vec![whole]
        }]
    );
    let first = actions
        .iter()
        .position(|a| matches!(a, Action::Present { .. }));
    let answers: Vec<usize> = actions
        .iter()
        .enumerate()
        .filter(|(_, a)| {
            matches!(
                a,
                Action::Send {
                    conn: 501,
                    event: Event::Presented
                }
            )
        })
        .map(|(i, _)| i)
        .collect();
    assert_eq!(answers.len(), 64);
    assert!(answers.iter().all(|&i| Some(i) > first), "{actions:?}");

    // Small rectangles are merged too: the 65th makes them their bounding box.
    for i in 0..65u32 {
        let r = Rect {
            x: i,
            y: i,
            w: 1,
            h: 1,
        };
        s.present(501, 0, &[r]);
    }
    let actions = s.take();
    assert!(actions.contains(&Action::Present {
        control: 501,
        buffer: 0,
        rects: vec![Rect {
            x: 0,
            y: 0,
            w: 65,
            h: 65
        }]
    }));

    // A flood, then Ctrl+Alt+Backspace in the same pass: the borrow ends, nothing is
    // copied from it, and the console is shown.
    for i in 0..64u8 {
        s.present(501, i % 2, &many);
    }
    chord(
        &mut s,
        &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::BACKSPACE],
    );
    let actions = s.take();
    assert!(!actions.iter().any(|a| matches!(a, Action::Present { .. })));
    assert!(actions.contains(&Action::EndBorrow { control: 501 }));
    assert!(actions.contains(&Action::Copy {
        screen: 1,
        rects: vec![s.whole()]
    }));

    // A flood, then a switch away in the same pass: nothing copied over screen 2; back
    // on 1, the latest buffer is shown once and one `Presented` is owed.
    let mut s = borrowed(true);
    for i in 0..64u8 {
        s.present(501, i % 2, &many);
    }
    chord(&mut s, &[usage::LEFT_SUPER, 0x3B]);
    let actions = s.take();
    assert!(!actions.iter().any(|a| matches!(a, Action::Present { .. })));
    assert!(sent(&actions, 501, &Event::Lost));
    chord(&mut s, &[usage::LEFT_SUPER, 0x3A]);
    let actions = s.take();
    let presents = actions
        .iter()
        .filter(|a| matches!(a, Action::Present { .. }))
        .count();
    assert_eq!(presents, 1, "{actions:?}");
    assert!(sent(&actions, 501, &Event::Regained));
    assert!(sent(&actions, 501, &Event::Presented));
}

#[test]
fn desktop_releases_the_borrow_and_restores_it_on_disconnect() {
    let mut s = borrowed(false);
    s.register_desktop().unwrap();
    s.switch(6, 1);
    let actions = s.take();
    assert!(sent(&actions, IDS.control, &Event::Lost));
    assert!(s.row_hidden());
    assert!(!actions.contains(&Action::Row));
    s.retire_desktop();
    assert_eq!(s.front(), 1);
    assert!(s.row_hidden());
    assert!(sent(&s.take(), IDS.control, &Event::Regained));
}
