//! What `tell` asks. Two of these come from Fude's `app`: the activation of one instance, and
//! that an unclear outcome is never tried again.
use super::*;
use crate::UNCLEAR;
use std::collections::BTreeMap;
use sumi_proto::app::{
    Instance, Intent,
    action::{self, Body, Call, Caller, Message, Method as Declared},
    control::{self, Open, ResultCode as Code},
};

const SESSION: u64 = 77;
fn live(serial: u64) -> Instance {
    Instance {
        session: SESSION,
        serial,
    }
}
fn code(serial: u64, result: Code) -> Vec<u8> {
    done(serial, 0, result)
}
fn done(serial: u64, instance: u64, result: Code) -> Vec<u8> {
    let mut b = vec![0; 64];
    let a = control::Answer {
        serial,
        instance,
        result,
    };
    let n = a.encode(&mut b).unwrap();
    b.truncate(n);
    b
}
fn message(serial: u64, target: Instance, body: Body) -> Vec<u8> {
    let mut b = vec![0; action::MAX];
    let m = Message {
        serial,
        target,
        body,
    };
    let n = m.encode(&mut b).unwrap();
    b.truncate(n);
    b
}
fn row(serial: u64, instance: u64, directory: &str, home: bool) -> Vec<u8> {
    let body = Body::Running {
        directory: directory.into(),
        home,
        background: home,
        ready: true,
    };
    message(serial, live(instance), body)
}
fn runs(instance: u64, directory: &str, home: bool) -> Running {
    let origin = if home { Origin::Home } else { Origin::System };
    Running {
        instance,
        place: Place {
            origin,
            directory: directory.into(),
        },
        background: home,
        ready: true,
    }
}
fn target(app: Option<&str>, instance: Option<u64>) -> Target {
    Target {
        app: app.map(Into::into),
        instance,
    }
}
fn edit() -> Target {
    target(Some("Edit.app"), None)
}
fn asked(b: &[u8]) -> Message {
    Message::decode(b, 0).unwrap()
}
fn why<T: std::fmt::Debug>(r: io::Result<T>) -> Option<Code> {
    Refused::code(&r.unwrap_err())
}

#[test]
fn the_running_apps_come_one_by_one() {
    let mut appd = replies(&[
        row(1, 3, "Edit.app", false),
        row(2, 9, "Edit.app", true),
        code(3, Code::Stale),
    ]);
    let list = Talk::new(&mut appd).running().unwrap();
    assert_eq!(
        list,
        [runs(3, "Edit.app", false), runs(9, "Edit.app", true)]
    );
    // Each one asks for what comes after the last number.
    for ((b, file), after) in appd.got.iter().zip([0, 3, 9]) {
        assert_eq!((asked(b).body, *file), (Body::List(after), None));
    }
    // A locked screen is no empty list.
    let mut appd = replies(&[code(1, Code::Denied)]);
    assert_eq!(why(Talk::new(&mut appd).running()), Some(Code::Denied));
}

/// The running apps of a desktop where some start and end while the list is read.
struct Changing {
    apps: BTreeMap<u64, &'static str>,
    /// Before the answer to this look, this app starts, or ends if it has no name.
    changes: Vec<(usize, u64, Option<&'static str>)>,
    looks: usize,
    reply: Vec<u8>,
}
impl Wire for &mut Changing {
    type File = u8;
    fn send(&mut self, b: &[u8], _: Option<u8>) -> io::Result<()> {
        let m = asked(b);
        let Body::List(after) = m.body else {
            panic!("{:?} was sent", m.body)
        };
        self.looks += 1;
        for &(at, number, name) in &self.changes {
            match name {
                _ if at != self.looks => (),
                Some(name) => drop(self.apps.insert(number, name)),
                None => drop(self.apps.remove(&number)),
            }
        }
        self.reply = match self.apps.range(after + 1..).next() {
            Some((&n, name)) => row(m.serial, n, name, false),
            None => code(m.serial, Code::Stale),
        };
        Ok(())
    }
    fn receive(&mut self, _: usize, _: bool) -> io::Result<Vec<u8>> {
        Ok(std::mem::take(&mut self.reply))
    }
}
#[test]
fn what_runs_all_along_is_listed_whatever_else_starts_or_ends() {
    let edits = [(2, "Meter.app"), (3, "Edit.app"), (4, "Edit.app")];
    for (changes, numbers) in [
        (vec![], &[2, 3, 4][..]),
        // One before the place that was reached, the one there, and one after it.
        (vec![(3, 2, None)], &[2, 3, 4]),
        (vec![(2, 2, None)], &[2, 3, 4]),
        (vec![(2, 3, None)], &[2, 4]),
        (vec![(2, 4, None)], &[2, 3]),
        // One that starts. It is missed if it had its number for long already, because the
        // user had to answer its permission question first.
        (vec![(2, 7, Some("Clock.app"))], &[2, 3, 4, 7]),
        (vec![(3, 1, Some("Clock.app"))], &[2, 3, 4]),
        (vec![(4, 7, Some("Clock.app"))], &[2, 3, 4, 7]),
        (
            vec![(2, 2, None), (2, 7, Some("Clock.app")), (4, 3, None)],
            &[2, 3, 4, 7],
        ),
    ] {
        let mut appd = Changing {
            apps: edits.into(),
            changes,
            looks: 0,
            reply: vec![],
        };
        let mut t = Talk::new(&mut appd);
        let list = t.running().unwrap();
        let found: Vec<_> = list.iter().map(|r| r.instance).collect();
        assert_eq!(found, numbers);
    }
}
/// Meter ends while the list is read, and both copies of Edit still count.
#[test]
fn two_copies_are_noticed_although_another_app_ends() {
    for at in 2..=4 {
        let mut appd = Changing {
            apps: [(2, "Meter.app"), (3, "Edit.app"), (4, "Edit.app")].into(),
            changes: vec![(at, 2, None)],
            looks: 0,
            reply: vec![],
        };
        // Any request that is no look would panic.
        let mut t = Talk::new(&mut appd);
        assert_eq!(why(t.quit(&edit())), Some(Code::Ambiguous));
        assert_eq!(why(t.send(&edit(), "save", &[])), Some(Code::Ambiguous));
    }
}
/// Else the list might never end.
#[test]
fn a_number_that_is_not_higher_ends_the_connection() {
    for (first, second) in [(3, 3), (3, 2)] {
        let mut appd = replies(&[
            row(1, first, "Edit.app", false),
            row(2, second, "Meter.app", false),
            code(3, Code::Stale),
        ]);
        let mut t = Talk::new(&mut appd);
        for _ in 0..2 {
            let e = t.running().unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::NotConnected);
        }
    }
}

#[test]
fn a_description_has_the_texts_and_types_of_each_action() {
    let method = Declared {
        name: "double".into(),
        arguments: vec![Type::Integer],
        result: Type::Integer,
        policy: Caller::User,
    };
    let body = Body::Description {
        method,
        label: "Double it".into(),
    };
    let mut appd = replies(&[
        row(1, 3, "Edit.app", false),
        code(2, Code::Stale),
        message(3, live(3), body),
        code(4, Code::Unsupported),
        // It has ended since it was listed.
        code(5, Code::Stale),
    ]);
    let mut t = Talk::new(&mut appd);
    let double = Method {
        name: "double".into(),
        arguments: vec![Type::Integer],
        result: Type::Integer,
        about: "Double it".into(),
    };
    assert_eq!(t.describe(&edit()).unwrap(), [double]);
    // The list has given the session, so a full target needs no other.
    let full = target(Some("Edit.app"), Some(3));
    assert_eq!(why(t.describe(&full)), Some(Code::Stale));
    let m = asked(&appd.got[4].0);
    assert_eq!((m.target, m.body), (live(3), Body::Describe(0)));
}

#[test]
fn an_action_goes_to_one_copy_with_its_values() {
    let values = [
        Value::Integer(-7),
        Value::Boolean(true),
        Value::String("42".into()),
    ];
    for (result, expected) in [
        (Value::Unit, None),
        (Value::Integer(42), Some(Value::Integer(42))),
    ] {
        let mut appd = replies(&[
            row(1, 3, "Edit.app", false),
            row(2, 4, "Meter.app", true),
            code(3, Code::Stale),
            message(4, live(4), Body::Result(result)),
        ]);
        // Its number alone is enough.
        let got = Talk::new(&mut appd).send(&target(None, Some(4)), "mix", &values);
        assert_eq!(got.unwrap(), expected);
        let m = asked(&appd.got[3].0);
        let call = Call {
            name: "mix".into(),
            arguments: values.to_vec(),
        };
        let directory = "Meter.app".into();
        assert_eq!(
            (m.target, m.body),
            (live(4), Body::Send { directory, call })
        );
    }
}

#[test]
fn explicit_activation_and_quit_use_the_requested_instance() {
    for intent in [Intent::Reopen, Intent::Quit] {
        let mut appd = replies(&[
            row(1, 7, "Notes.app", false),
            row(2, 19, "Notes.app", false),
            code(3, Code::Stale),
            done(4, 19, Code::Handled),
            // Another copy than the one that was asked: what happened is not clear.
            done(5, 7, Code::Handled),
        ]);
        let mut t = Talk::new(&mut appd);
        let to = target(Some("Notes.app"), Some(19));
        let mut ask = || match intent {
            Intent::Quit => t.quit(&to),
            _ => t.activate(&to),
        };
        ask().unwrap();
        assert_eq!(ask().unwrap_err().kind(), UNCLEAR);
        let q = Open::decode(&appd.got[3].0, 0).unwrap();
        assert_eq!((q.directory, q.intent, q.target), ("Notes.app", intent, 19));
    }
}

/// Without a number that would mean any copy.
#[test]
fn a_target_that_is_not_exactly_one_copy_gets_nothing() {
    let list = |rows: &[Vec<u8>]| {
        let end = code(rows.len() as u64 + 1, Code::Stale);
        replies(&[rows, &[end]].concat())
    };
    let twice = [row(1, 3, "Edit.app", false), row(2, 9, "Edit.app", true)];
    for (to, expected) in [
        (edit(), Code::Ambiguous),
        (target(Some("Nope.app"), None), Code::Stale),
        (target(Some("Nope.app"), Some(3)), Code::Stale),
        (target(Some("Edit.app"), Some(0)), Code::Stale),
        (target(None, Some(4)), Code::Stale),
    ] {
        let mut appd = list(&twice);
        assert_eq!(why(Talk::new(&mut appd).quit(&to)), Some(expected));
        assert_eq!(appd.got.len(), 3, "{to:?}");
    }
}

#[test]
fn uncertain_results_are_never_retried() {
    let first = [row(1, 3, "Edit.app", false), code(2, Code::Stale)];
    let late = done(9, 3, Code::Handled);
    let unasked = message(3, live(3), Body::Result(Value::Unit));
    // `appd` says so itself, and is still there.
    let mut appd = replies(&[&first[..], &[code(3, Code::Uncertain)]].concat());
    let mut t = Talk::new(&mut appd);
    assert_eq!(why(t.quit(&edit())), Some(Code::Uncertain));
    assert!(t.running().is_err());
    assert_eq!(appd.got.len(), 4);
    // No clear answer came.
    for reply in [
        vec![],
        vec![late],
        vec![b"nonsense".to_vec()],
        vec![unasked],
    ] {
        let mut appd = replies(&[&first[..], &reply].concat());
        let mut t = Talk::new(&mut appd);
        let e = t.quit(&edit()).unwrap_err();
        assert_eq!((e.kind(), Refused::code(&e)), (UNCLEAR, None));
        let e = t.running().unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotConnected);
        assert_eq!(appd.got.len(), 3);
    }
    // The same for an action, also if its result is one that cannot be read here.
    let mut appd = replies(&first);
    let sent = Talk::new(&mut appd).send(&edit(), "print", &[]);
    assert_eq!(sent.unwrap_err().kind(), UNCLEAR);
    assert_eq!(appd.got.len(), 3);
}

/// To look changes nothing, so there is nothing to be uncertain about.
#[test]
fn a_look_without_an_answer_only_ends_the_connection() {
    let mut appd = replies(&[b"nonsense".to_vec()]);
    let e = Talk::new(&mut appd).running().unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::NotConnected);
    let mut appd = replies(&[row(1, 3, "Edit.app", false), code(2, Code::Stale)]);
    let e = Talk::new(&mut appd).describe(&edit()).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::NotConnected);
}

#[test]
fn too_many_connections_is_busy_for_tell_too() {
    for refuses in [0, 1] {
        let mut appd = replies(&[BUSY.to_vec()]);
        appd.refuses = refuses;
        let mut t = Talk::new(&mut appd);
        assert_eq!(why(t.running()), Some(Code::Busy));
        let e = t.running().unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotConnected);
    }
}

#[test]
fn values_that_do_not_fit_are_not_sent() {
    let long = "a".repeat(4097);
    let mut appd = replies(&[row(1, 3, "Edit.app", false), code(2, Code::Stale)]);
    let sent = Talk::new(&mut appd).send(&edit(), "say", &[Value::String(long)]);
    let e = sent.unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(Refused::code(&e), None);
    assert_eq!(appd.got.len(), 2);
}
