//! What `security` asks.
use super::*;
use crate::UNCLEAR;
use sumi_proto::app::{
    consent::{ALL, BACKGROUND, GEOMETRY, OVERLAY},
    control::{self, ResultCode as Code},
    permissions::{self, Identity, Operation, Query, Record, SIZE},
};

fn id(n: u8) -> Identity {
    Identity {
        installation: [n; 32],
        code: [57; 32],
    }
}
fn code(serial: u64, result: Code) -> Vec<u8> {
    let mut b = vec![0; 64];
    let a = control::Answer {
        serial,
        // Only this answer is about a running app.
        instance: u64::from(result == Code::Handled),
        result,
    };
    let n = a.encode(&mut b).unwrap();
    b.truncate(n);
    b
}
fn row(serial: u64, home: bool, directory: &str, n: u8, rights: [u16; 3]) -> Vec<u8> {
    let mut b = vec![0; SIZE];
    let [allowed, denied, live] = rights;
    let r = Record {
        serial,
        identity: id(n),
        system: !home,
        directory,
        allowed,
        denied,
        live,
    };
    let n = r.encode(&mut b).unwrap();
    b.truncate(n);
    b
}
fn place(origin: Origin, directory: &str) -> Place {
    Place {
        origin,
        directory: directory.into(),
    }
}
/// Glaze from both folders.
fn both() -> [Vec<u8>; 3] {
    [
        row(1, false, "Glaze.app", 1, [0; 3]),
        row(2, true, "Glaze.app", 2, [GEOMETRY, 0, GEOMETRY]),
        code(3, Code::Stale),
    ]
}
fn why<T: std::fmt::Debug>(r: io::Result<T>) -> Option<Code> {
    Refused::code(&r.unwrap_err())
}
fn operation(b: &[u8]) -> Operation<'_> {
    Query::decode(b).unwrap().op
}

#[test]
fn every_app_comes_with_its_rights_by_name() {
    let mut appd = replies(&[
        row(1, false, "Snow.app", 1, [ALL, 0, OVERLAY]),
        row(2, true, "My App.app", 2, [0, GEOMETRY | BACKGROUND, 0]),
        row(3, true, "Snow.app", 3, [0; 3]),
        code(4, Code::Stale),
    ]);
    let rights = |place, [allowed, denied, live]: [&[&str]; 3]| {
        let names = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect();
        Rights {
            place,
            allowed: names(allowed),
            denied: names(denied),
            live: names(live),
        }
    };
    let (system, home) = (Origin::System, Origin::Home);
    assert_eq!(
        Talk::new(&mut appd).rights().unwrap(),
        [
            rights(place(system, "Snow.app"), [&RIGHTS, &[], &["overlay"]]),
            rights(
                place(home, "My App.app"),
                [&[], &["geometry", "desktop"], &[]]
            ),
            rights(place(home, "Snow.app"), [&[], &[], &[]]),
        ]
    );
    // Each request names the last place, and not how many came before it.
    let at = |home, directory| Some(permissions::Place { home, directory });
    let last = [
        None,
        at(false, "Snow.app"),
        at(true, "My App.app"),
        at(true, "Snow.app"),
    ];
    for ((b, file), last) in appd.got.iter().zip(last) {
        assert_eq!((operation(b), *file), (Operation::List(last), None));
    }
}

/// Else the list might never end, or hide a second app of the same name.
#[test]
fn a_place_that_does_not_come_later_ends_the_connection() {
    for (home, directory) in [(true, "Glaze.app"), (true, "Edit.app"), (false, "Zoom.app")] {
        let mut appd = replies(&[
            row(1, true, "Glaze.app", 1, [0; 3]),
            row(2, home, directory, 2, [0; 3]),
            code(3, Code::Stale),
        ]);
        let mut t = Talk::new(&mut appd);
        let glaze = place(Origin::Home, "Glaze.app");
        for e in [t.rights().unwrap_err(), t.reset(&glaze, None).unwrap_err()] {
            assert_eq!(e.kind(), io::ErrorKind::NotConnected);
        }
        assert_eq!(appd.got.len(), 2);
    }
}

#[test]
fn a_reset_names_the_installation_that_was_listed() {
    for (right, bits) in [
        (Some("overlay"), OVERLAY),
        (Some("geometry"), GEOMETRY),
        (Some("desktop"), BACKGROUND),
        (None, ALL),
    ] {
        for (origin, n) in [(Origin::System, 1), (Origin::Home, 2)] {
            for listed in [false, true] {
                let mut appd = replies(&[&both()[..], &[code(4, Code::Reset)]].concat());
                let mut t = Talk::new(&mut appd);
                if listed {
                    t.rights().unwrap();
                }
                t.reset(&place(origin, "Glaze.app"), right).unwrap();
                // It does not list them again: that could find another installation.
                assert_eq!(appd.got.len(), 4);
                assert_eq!(operation(&appd.got[3].0), Operation::Reset(id(n), bits));
            }
        }
    }
}

/// Glaze was replaced between the two, and Snow removed.
#[test]
fn the_last_list_decides_what_a_reset_means() {
    let mut appd = replies(&[
        row(1, true, "Glaze.app", 1, [GEOMETRY, 0, 0]),
        row(2, true, "Snow.app", 2, [OVERLAY, 0, 0]),
        code(3, Code::Stale),
        row(4, true, "Glaze.app", 3, [0; 3]),
        code(5, Code::Stale),
        code(6, Code::Reset),
    ]);
    let mut t = Talk::new(&mut appd);
    let [glaze, snow] = ["Glaze.app", "Snow.app"].map(|d| place(Origin::Home, d));
    assert_eq!(t.rights().unwrap().len(), 2);
    let again = t.rights().unwrap();
    assert_eq!(again.len(), 1);
    assert!(again[0].allowed.is_empty());
    assert_eq!(why(t.reset(&snow, None)), Some(Code::Stale));
    t.reset(&glaze, None).unwrap();
    assert_eq!(appd.got.len(), 6);
    assert_eq!(operation(&appd.got[5].0), Operation::Reset(id(3), ALL));
}

#[test]
fn an_app_or_a_right_that_is_not_there_resets_nothing() {
    let mut appd = replies(&both());
    let mut t = Talk::new(&mut appd);
    let other = place(Origin::Home, "Other.app");
    assert_eq!(why(t.reset(&other, None)), Some(Code::Stale));
    let glaze = place(Origin::Home, "Glaze.app");
    for right in ["", "camera", "geometry,desktop"] {
        let e = t.reset(&glaze, Some(right)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    }
    assert_eq!(appd.got.len(), 3);
}

#[test]
fn a_reset_is_never_tried_again() {
    let glaze = place(Origin::Home, "Glaze.app");
    // The app was replaced, the decision could not be stored, or the screen was locked.
    for result in [Code::Stale, Code::Failed, Code::Denied] {
        let mut appd = replies(&[&both()[..], &[code(4, result)]].concat());
        let mut t = Talk::new(&mut appd);
        assert_eq!(why(t.reset(&glaze, Some("geometry"))), Some(result));
        assert_eq!(appd.got.len(), 4);
    }
    // No clear answer came. `Handled` is not the answer to a reset.
    for reply in [
        vec![],
        vec![code(9, Code::Reset)],
        vec![code(4, Code::Handled)],
        vec![b"nonsense".to_vec()],
        vec![row(4, true, "Glaze.app", 2, [0; 3])],
    ] {
        let mut appd = replies(&[&both()[..], &reply].concat());
        let mut t = Talk::new(&mut appd);
        let e = t.reset(&glaze, None).unwrap_err();
        assert_eq!((e.kind(), Refused::code(&e)), (UNCLEAR, None));
        let e = t.reset(&glaze, None).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotConnected);
        assert_eq!(appd.got.len(), 4);
    }
}

/// To look changes nothing, so there is nothing to be uncertain about. And a refused look is no
/// empty list.
#[test]
fn a_look_at_the_rights_can_fail() {
    for (reply, expected) in [
        (code(1, Code::Denied), Some(Code::Denied)),
        (code(1, Code::Failed), Some(Code::Failed)),
        (BUSY.to_vec(), Some(Code::Busy)),
        (b"nonsense".to_vec(), None),
    ] {
        let mut appd = replies(&[reply]);
        let e = Talk::new(&mut appd).rights().unwrap_err();
        assert_eq!(Refused::code(&e), expected);
        assert_eq!(expected.is_none(), e.kind() == io::ErrorKind::NotConnected);
    }
}
