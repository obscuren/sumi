use super::*;
use sumi_proto::screen::mods;
#[test]
fn clipboard_is_bound_to_the_actual_physical_operation() {
    use admission::{Evidence, Purpose::*};
    let mut k = Keyboard::default();
    let q = Evidence {
        purpose: Paste,
        epoch: 1,
        serial: 1,
    };
    k.issue(1, 10, &[key(6, 1, mods::SUPER)]).unwrap();
    assert!(k.exchange(q, 11).is_err());
    k.exchange(Evidence { purpose: Copy, ..q }, 11).unwrap();
    assert!(
        k.consume(
            &Activate {
                epoch: 1,
                serial: 1,
                target: 3
            },
            11
        )
        .is_err()
    );
    k.issue(1, 20, &[key(0x19, 1, mods::SUPER)]).unwrap();
    let q = Evidence { serial: 2, ..q };
    k.exchange(q, 21).unwrap();
    assert!(k.exchange(q, 22).is_err());
}
#[test]
fn keyboard_confirmation_can_only_open_the_trusted_chooser() {
    use admission::{Evidence, Purpose::*};
    let mut k = Keyboard::default();
    let q = Evidence {
        purpose: Open,
        epoch: 1,
        serial: 1,
    };
    k.issue(1, 11, &[key(0x28, 1, 0)]).unwrap();
    assert!(
        k.exchange(
            Evidence {
                purpose: Paste,
                ..q
            },
            12
        )
        .is_err()
    );
    k.exchange(q, 12).unwrap();
    assert!(
        k.exchange(
            Evidence {
                purpose: SaveAs,
                ..q
            },
            13
        )
        .is_err()
    );
    k.issue(1, 14, &[key(4, 1, 0)]).unwrap();
    assert!(k.exchange(Evidence { serial: 2, ..q }, 15).is_err());
}
fn key(code: u16, value: i32, mods: u16) -> LocalInput {
    LocalInput {
        kind: KEY,
        time_ns: 10,
        code,
        value,
        mods,
        position: None,
    }
}
const MS: u64 = 1_000_000;
fn at(ms: u64, code: u16, mods: u16) -> LocalInput {
    LocalInput {
        time_ns: ms * MS,
        ..key(code, 1, mods)
    }
}
fn middle(ms: u64) -> LocalInput {
    LocalInput {
        kind: BUTTON,
        position: Some((4, 4)),
        ..at(ms, 3, 0)
    }
}
/// One press on its own, in the window's first focus. What comes back is its proof.
fn press(k: &mut Keyboard, e: LocalInput) -> admission::Evidence {
    let g = k.issue(1, e.time_ns, &[e]).unwrap().unwrap();
    admission::Evidence {
        purpose: admission::Purpose::Paste,
        epoch: g.epoch,
        serial: g.serial,
    }
}
#[test]
fn a_quick_next_press_does_not_take_the_proof_of_a_clipboard_press() {
    use admission::{Evidence, Purpose::*};
    for (e, purpose) in [
        (at(10, 6, mods::SUPER), Copy),
        (at(10, 0x1b, mods::SUPER), Cut),
        (at(10, 0x19, mods::SUPER), Paste),
        (middle(10), Primary),
    ] {
        for next in [at(340, 0x28, 0), middle(340)] {
            let mut k = Keyboard::default();
            let q = Evidence {
                purpose,
                ..press(&mut k, e.clone())
            };
            press(&mut k, next);
            // Only for what the person pressed, and once.
            for other in [Copy, Cut, Paste, Primary, Drag, Open, SaveAs] {
                if other != purpose {
                    let q = Evidence {
                        purpose: other,
                        ..q
                    };
                    assert!(k.exchange(q, 350 * MS).is_err(), "{purpose:?} as {other:?}");
                }
            }
            assert_eq!(k.exchange(q, 350 * MS), Ok(()), "{purpose:?}");
            assert!(k.exchange(q, 351 * MS).is_err());
        }
    }
}
#[test]
fn a_batch_ends_with_its_clipboard_press() {
    let (v, enter) = (at(10, 0x19, mods::SUPER), at(12, 0x28, 0));
    let up = LocalInput {
        value: 0,
        ..v.clone()
    };
    let held = LocalInput {
        value: 2,
        ..v.clone()
    };
    let left = LocalInput {
        code: 1,
        ..middle(1)
    };
    let codes = |events: &[LocalInput]| {
        parts(events.to_vec())
            .iter()
            .map(|p| p.iter().map(|e| (e.code, e.value)).collect::<Vec<_>>())
            .collect::<Vec<_>>()
    };
    // Nothing to cut: most batches have no such press, or end with it.
    for whole in [
        vec![at(1, 4, 0), enter.clone()],
        vec![at(1, 4, 0), v.clone()],
        vec![held.clone(), up.clone(), at(1, 0x19, 0), enter.clone()],
        vec![middle(1)],
        // Other presses with a purpose: a drag, the file chooser.
        vec![left.clone(), at(2, 4, 0)],
        vec![
            at(1, 0x12, mods::SUPER),
            at(2, 0x16, mods::SUPER),
            at(3, 4, 0),
        ],
        vec![enter.clone(), at(13, 4, 0)],
    ] {
        assert_eq!(parts(whole.clone()), [whole]);
    }
    assert_eq!(
        codes(&[at(1, 4, 0), v.clone(), up, middle(11), enter.clone()]),
        [
            vec![(4, 1), (0x19, 1)],
            vec![(0x19, 0), (3, 1)],
            vec![(0x28, 1)]
        ]
    );
    // Each part gets the proof of its press.
    let mut k = Keyboard::default();
    let proofs: Vec<_> = parts(vec![v.clone(), v.clone(), enter])
        .iter()
        .map(|p| k.issue(1, 20 * MS, p).unwrap().unwrap().serial)
        .collect();
    let q = admission::Evidence {
        purpose: admission::Purpose::Paste,
        epoch: 1,
        serial: proofs[0],
    };
    k.exchange(q, 30 * MS).unwrap();
    let q = admission::Evidence {
        serial: proofs[1],
        ..q
    };
    k.exchange(q, 31 * MS).unwrap();
    // A full batch does not become a message for each event.
    let many = vec![v; sumi_proto::screen::MAX_INPUTS];
    assert_eq!(parts(many.clone()).len(), 9);
    assert_eq!(parts(many.clone()).concat(), many);
}
#[test]
fn two_quick_pastes_have_a_proof_each_and_go_in_order() {
    let paste = |ms| at(ms, 0x19, mods::SUPER);
    let mut k = Keyboard::default();
    let first = press(&mut k, paste(10));
    let second = press(&mut k, paste(100));
    press(&mut k, at(200, 0x28, 0));
    k.exchange(first, 300 * MS).unwrap();
    k.exchange(second, 400 * MS).unwrap();
    // A program cannot take the later one and save up the earlier one.
    for later_is_last in [false, true] {
        let mut k = Keyboard::default();
        let first = press(&mut k, paste(10));
        let second = press(&mut k, paste(100));
        if !later_is_last {
            press(&mut k, at(200, 0x28, 0));
        }
        k.exchange(second, 300 * MS).unwrap();
        assert!(k.exchange(first, 301 * MS).is_err());
    }
}
#[test]
fn a_kept_proof_ends_with_its_time_the_focus_and_the_bound() {
    use admission::Evidence;
    let paste = |ms| at(ms, 0x19, mods::SUPER);
    let start = || {
        let mut k = Keyboard::default();
        let q = press(&mut k, paste(10));
        press(&mut k, at(20, 4, 0));
        (k, q)
    };
    // Two seconds from its own press, whatever is pressed later.
    let (mut k, q) = start();
    press(&mut k, at(1900, 4, 0));
    assert!(k.exchange(q, 2010 * MS).is_err());
    let (mut k, q) = start();
    assert_eq!(k.exchange(q, 2010 * MS - 1), Ok(()));
    // The focus, and the seat's epoch, which resets the focus.
    let (mut k, q) = start();
    k.reset();
    assert!(k.exchange(q, 30 * MS).is_err());
    let (mut k, q) = start();
    assert!(k.exchange(Evidence { epoch: 2, ..q }, 30 * MS).is_err());
    assert!(k.exchange(Evidence { serial: 2, ..q }, 30 * MS).is_err());
    // Not more than eight at a time, the last press among them.
    let mut k = Keyboard::default();
    let all: Vec<_> = (0..20).map(|i| press(&mut k, paste(10 + i))).collect();
    let good = all.iter().map(|q| k.exchange(*q, 50 * MS).is_ok());
    assert!(good.eq((0..20).map(|i| i >= 12)), "the last eight");
}
/// A button of a Kami app saves a file with such a press. The tests of Kami copy this rule, in `takes` of
/// `runtime/clipboard/tests/views.rs`, so change it there too.
#[test]
fn a_file_is_saved_for_return_a_click_or_super_s_and_not_for_space() {
    let click = |code, mods| LocalInput {
        code,
        mods,
        ..middle(10)
    };
    for (e, saves) in [
        (at(10, 0x28, 0), true),
        (click(1, 0), true),
        (at(10, 0x16, mods::SUPER), true),
        (at(10, 0x2c, 0), false),
        (at(10, 0x28, mods::SHIFT), false),
        (click(1, mods::SHIFT), false),
        (click(2, 0), false),
        (at(10, 0x12, mods::SUPER), false),
    ] {
        let mut k = Keyboard::default();
        let what = format!("{e:?}");
        let q = admission::Evidence {
            purpose: admission::Purpose::SaveAs,
            ..press(&mut k, e)
        };
        assert_eq!(k.exchange(q, 30 * MS).is_ok(), saves, "{what}");
    }
}
#[test]
fn only_clipboard_presses_outlive_the_next_press() {
    use admission::{Evidence, Purpose::*};
    let left = LocalInput {
        code: 1,
        ..middle(10)
    };
    for (e, purpose) in [
        (at(10, 0x12, mods::SUPER), Open),
        (at(10, 0x16, mods::SUPER), SaveAs),
        (at(10, 0x28, 0), Open),
        (left.clone(), Drag),
        (left, Open),
    ] {
        let mut k = Keyboard::default();
        let q = Evidence {
            purpose,
            ..press(&mut k, e)
        };
        press(&mut k, at(20, 4, 0));
        assert!(k.exchange(q, 30 * MS).is_err(), "{purpose:?}");
    }
    // Another proof that is used takes none of them with it.
    let mut k = Keyboard::default();
    let q = press(&mut k, at(10, 0x19, mods::SUPER));
    let open = Evidence {
        purpose: Open,
        ..press(&mut k, at(20, 0x28, 0))
    };
    assert_eq!(k.exchange(open, 30 * MS), Ok(()));
    assert_eq!(k.exchange(q, 30 * MS), Ok(()));
    // An earlier paste activates nothing and allows no permission.
    let mut k = Keyboard::default();
    let q = press(&mut k, at(10, 0x19, mods::SUPER));
    press(&mut k, at(20, 4, 0));
    let activate = Activate {
        epoch: q.epoch,
        serial: q.serial,
        target: 3,
    };
    assert!(k.consume(&activate, 30 * MS).is_err());
    assert_eq!(k.exchange(q, 30 * MS), Ok(()));
    // A paste that activated something is used up.
    let mut k = Keyboard::default();
    let q = press(&mut k, at(10, 0x19, mods::SUPER));
    k.consume(&activate, 15 * MS).unwrap();
    press(&mut k, at(20, 4, 0));
    assert!(k.exchange(q, 30 * MS).is_err());
}
#[test]
fn text_is_opt_in_and_never_derived_from_releases_or_shortcuts() {
    let mut k = Keyboard::default();
    let events = [
        key(4, 1, mods::SHIFT),
        key(4, 0, 0),
        key(4, 2, 0),
        key(5, 1, mods::CTRL),
        key(6, 1, mods::SUPER),
    ];
    assert!(k.edits(&events).is_empty());
    k.set_text(true);
    assert_eq!(
        k.edits(&events),
        [
            Edit {
                index: 0,
                kind: COMMIT_TEXT,
                text: "A".into()
            },
            Edit {
                index: 2,
                kind: COMMIT_TEXT,
                text: "a".into()
            }
        ]
    );
}
/// The first key can come right after the focus. Only the wish is taken before that.
#[test]
fn a_window_without_the_focus_can_only_ask_for_text() {
    for ordinal in [SetTextInput::OP, SetPointer::OP, Activate::OP] {
        assert!(may_ask(ordinal, true));
        assert_eq!(may_ask(ordinal, false), ordinal == SetTextInput::OP);
    }
    let mut k = Keyboard::default();
    k.set_text(true);
    // As for a new focus.
    k.reset();
    assert_eq!(k.edits(&[key(8, 1, 0)])[0].text, "e");
}
#[test]
fn a_dead_key_can_commit_once_cancel_or_be_lost_with_focus() {
    let mut k = Keyboard::default();
    k.set_text(true);
    let acute = key(0x34, 1, mods::ALT);
    let e = key(8, 1, 0);
    let out = k.edits(&[acute.clone(), e.clone()]);
    assert_eq!(out.len(), 2);
    assert_eq!((out[0].kind, out[1].kind), (PREEDIT, COMMIT_TEXT));
    assert_eq!(out[1].text, "é");
    assert_eq!(
        k.edits(&[acute.clone(), key(0x29, 1, 0)])[1].kind,
        CANCEL_TEXT
    );
    k.edits(&[acute]);
    k.reset();
    assert_eq!(k.edits(&[e])[0].text, "e");
}
#[test]
fn gesture_rejects_reuse_expiry_repeat_other_connection_and_old_focus() {
    let mut k = Keyboard::default();
    let mut other = Keyboard::default();
    let q = Activate {
        epoch: 3,
        serial: 1,
        target: 1,
    };
    assert_eq!(
        k.issue(3, 10, &[key(4, 2, 0), key(4, 0, 0), key(0xe3, 1, 0)])
            .unwrap(),
        None
    );
    k.issue(3, 11, &[key(4, 1, 0)]).unwrap().unwrap();
    assert!(other.consume(&q, 12).is_err());
    assert!(
        k.consume(
            &Activate {
                epoch: 2,
                ..q.clone()
            },
            13
        )
        .is_err()
    );
    assert!(k.consume(&q, 14).is_ok());
    assert!(k.consume(&q, 15).is_err());
    let next = k.issue(3, 11, &[key(4, 1, 0)]).unwrap().unwrap();
    assert!(
        k.consume(
            &Activate {
                serial: next.serial,
                ..q.clone()
            },
            next.expires
        )
        .is_err()
    );
    k.reset();
    assert!(
        k.consume(
            &Activate {
                serial: next.serial,
                ..q
            },
            12
        )
        .is_err()
    );
}

#[test]
fn responder_changes_end_composition_before_the_next_batched_key() {
    let mut k = Keyboard::default();
    k.set_text(true);
    for boundary in [
        LocalInput {
            kind: BUTTON,
            position: Some((20, 30)),
            ..key(1, 1, 0)
        },
        LocalInput {
            kind: BUTTON,
            position: Some((20, 30)),
            ..key(2, 1, 0)
        },
        LocalInput {
            kind: BUTTON,
            position: Some((20, 30)),
            ..key(1, 0, 0)
        },
        key(0x28, 1, 0),
        key(0x65, 1, 0),
        key(0x43, 1, mods::SHIFT),
        key(0x2b, 1, 0),
    ] {
        let edits = k.edits(&[key(0x34, 1, mods::ALT), boundary.clone(), key(8, 1, 0)]);
        assert_eq!(
            edits,
            [
                Edit {
                    index: 0,
                    kind: PREEDIT,
                    text: "´".into()
                },
                Edit {
                    index: 2,
                    kind: COMMIT_TEXT,
                    text: "e".into()
                },
            ],
            "{boundary:?}"
        );
    }
}
/// What a program can put into the log is bounded by what the person pressed.
#[test]
fn a_clipboard_press_has_one_line_in_the_log() {
    use admission::{Evidence, Purpose::*};
    let say = |k: &mut Keyboard, q: Evidence, ms: u64| {
        let pressed = k.pressed(&q);
        let allowed = k.exchange(q, ms * MS).is_ok();
        k.note(&q, pressed, ms * MS, allowed).map(|n| n.to_string())
    };
    let line = |text: &str| Some(format!("clipboard: {text}"));
    // Whichever it is, the last press or an earlier one.
    for (e, purpose, what) in [
        (at(10, 6, mods::SUPER), Copy, "copy"),
        (at(10, 0x1b, mods::SUPER), Cut, "cut"),
        (at(10, 0x19, mods::SUPER), Paste, "paste"),
        (middle(10), Primary, "middle click"),
    ] {
        for earlier in [false, true] {
            let mut k = Keyboard::default();
            let q = Evidence {
                purpose,
                ..press(&mut k, e.clone())
            };
            if earlier {
                press(&mut k, at(20, 4, 0));
            }
            let allowed = format!("{what} allowed 1312 ms after its press");
            assert_eq!(say(&mut k, q, 1322), line(&allowed));
            assert_eq!(say(&mut k, q, 1323), None, "it asks again");
            // Too late, and then again and again.
            let mut k = Keyboard::default();
            let q = Evidence {
                purpose,
                ..press(&mut k, e.clone())
            };
            if earlier {
                press(&mut k, at(20, 4, 0));
            }
            let refused = format!("{what} refused 2000 ms after its press");
            assert_eq!(say(&mut k, q, 2010), line(&refused));
            assert_eq!(say(&mut k, q, 2011), None);
        }
    }
    // The window has lost the focus since, or another program has the serial.
    let mut k = Keyboard::default();
    let q = press(&mut k, at(10, 0x19, mods::SUPER));
    k.reset();
    let gone = line("paste refused, its press does not count any more");
    assert_eq!(say(&mut k, q, 20), gone);
    // There was no such press.
    for serial in [0, 2, u64::MAX] {
        assert_eq!(say(&mut k, Evidence { serial, ..q }, 20), None);
    }
    // One that is allowed after a refusal is told too, as when the window came back.
    let mut k = Keyboard::default();
    let q = press(&mut k, at(10, 0x19, mods::SUPER));
    let pressed = k.pressed(&q);
    assert!(k.note(&q, pressed, 20 * MS, false).is_some());
    assert_eq!(
        say(&mut k, q, 30),
        line("paste allowed 20 ms after its press")
    );
    // Other questions have none.
    for purpose in [Active, Drag, Open, SaveAs] {
        let mut k = Keyboard::default();
        let q = press(&mut k, at(10, 0x19, mods::SUPER));
        assert_eq!(say(&mut k, Evidence { purpose, ..q }, 20), None);
    }
}
