use super::*;
use sumi_proto::screen::mods;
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
