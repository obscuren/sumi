use super::*;

const EDIT: App = App {
    origin: None,
    directory: "Edit.app",
};
const FILE: Request = Request::File {
    serial: 7,
    name: "notes.txt",
    app: None,
    mime: None,
    keep: Keep::No,
};
fn requests() -> Vec<Request<'static>> {
    let mut list = vec![FILE];
    for origin in [None, Some(Origin::System), Some(Origin::Home)] {
        let app = App { origin, ..EDIT };
        list.push(Request::Start {
            serial: u64::MAX,
            app,
        });
        for keep in [Keep::No, Keep::Always, Keep::Forget] {
            list.push(Request::File {
                serial: 1,
                name: "犬\x1b[2J.txt",
                app: Some(app),
                mime: Some("text/plain"),
                keep,
            });
        }
    }
    list
}
fn choice(n: usize) -> Choice {
    let origin = [Origin::System, Origin::Home][n % 2];
    Choice {
        place: Place {
            origin,
            directory: format!("{n:0>251}.app"),
        },
        name: "N".repeat(128),
        mime: format!("text/{}", "x".repeat(123)),
    }
}
fn answers() -> Vec<Answer> {
    let text = String::from;
    let places = |n| (0..n).map(|n| choice(n).place).collect();
    let choose = |n, more, unsaved: Option<String>| Answer::Choose {
        apps: (0..n).map(choice).collect(),
        more,
        unsaved,
    };
    vec![
        Answer::Opened {
            app: text("Édit"),
            unsaved: None,
        },
        Answer::Opened {
            app: text("Edit"),
            unsaved: Some(text("disk full")),
        },
        choose(1, false, None),
        choose(1, false, Some(text(""))),
        choose(2, true, Some(text("disk full"))),
        // The longest answer there is.
        choose(CHOICES, true, Some("r".repeat(255))),
        Answer::Ambiguous(places(2)),
        Answer::Nothing {
            kind: text("PNG image"),
        },
        Answer::Unknown,
        Answer::Unsupported { kind: text("") },
        Answer::Broken {
            reason: "r".repeat(255),
        },
        Answer::Missing,
        Answer::Refused,
        Answer::Expired,
        Answer::Uncertain,
        Answer::Busy,
        Answer::Outdated { app: text("Edit") },
        Answer::Ended { app: text("Edit") },
    ]
}

#[test]
fn requests_arrive_as_they_were_sent() {
    for q in requests() {
        let b = q.encode().unwrap();
        assert!(b.len() <= REQUEST_MAX && b.starts_with(Request::PREFIX));
        assert_eq!(Request::decode(&b, q.handles()), Ok(q));
        for handles in [1 - q.handles(), 2] {
            assert_eq!(Request::decode(&b, handles), Err(Error::Invalid), "{q:?}");
        }
        for n in 0..b.len() {
            assert!(Request::decode(&b[..n], q.handles()).is_err(), "{q:?} {n}");
        }
        assert!(Request::decode(&[&b[..], &[0]].concat(), q.handles()).is_err());
    }
}
#[test]
fn answers_arrive_as_they_were_sent() {
    for a in answers() {
        let b = a.encode(9).unwrap();
        assert!(b.len() <= ANSWER_MAX, "{a:?}");
        assert_eq!(Answer::decode(&b), Ok((9, a.clone())));
        for n in 0..b.len() {
            assert!(Answer::decode(&b[..n]).is_err(), "{a:?} {n}");
        }
        assert!(Answer::decode(&[&b[..], &[0]].concat()).is_err());
        assert!(a.encode(0).is_err());
    }
}
#[test]
fn a_file_name_has_no_folder() {
    let long = "n".repeat(256);
    for bad in ["", "/etc/passwd", "a/b", "a/", "a\0b", &long] {
        let q = Request::File {
            serial: 1,
            name: bad,
            app: None,
            mime: None,
            keep: Keep::No,
        };
        assert!(q.encode().is_err(), "{bad:?}");
    }
    let mut b = FILE.encode().unwrap();
    let at = b.windows(5).position(|w| w == b"notes").unwrap();
    b[at] = b'/';
    assert!(Request::decode(&b, 1).is_err());
}
#[test]
fn an_app_is_the_name_of_a_bundle_and_never_a_path() {
    for directory in ["", "Edit", ".app", "../Edit.app", "a/b.app", "a\nb.app"] {
        let app = App {
            origin: None,
            directory,
        };
        let q = Request::Start { serial: 1, app };
        assert!(q.encode().is_err(), "{directory:?}");
    }
}
#[test]
fn a_type_is_written_like_a_type() {
    let long = format!("text/{}", "x".repeat(124));
    for mime in ["", "text", "text/", "/plain", "text/a/b", "Text/a", &long] {
        let q = Request::File {
            serial: 1,
            name: "a",
            app: None,
            mime: Some(mime),
            keep: Keep::No,
        };
        assert!(q.encode().is_err(), "{mime:?}");
    }
}
#[test]
fn no_byte_can_mean_something_unknown() {
    // Whatever one changed byte turns a message into, it is refused or it is a
    // message that can be written in the same way.
    for q in requests() {
        let b = q.encode().unwrap();
        for at in 0..b.len() {
            for v in 0..=255 {
                let mut b = b.clone();
                b[at] = v;
                if let Ok(got) = Request::decode(&b, q.handles()) {
                    assert_eq!(got.encode().unwrap(), b);
                }
            }
        }
    }
    // The longest answers only repeat what the shorter ones have.
    let short = answers().into_iter().map(|a| a.encode(9).unwrap());
    for b in short.filter(|b| b.len() < 800) {
        for at in 0..b.len() {
            for v in 0..=255 {
                let mut b = b.clone();
                b[at] = v;
                if let Ok((serial, got)) = Answer::decode(&b) {
                    assert_eq!(got.encode(serial).unwrap(), b);
                }
            }
        }
    }
    let mut b = FILE.encode().unwrap();
    assert_eq!(b[13], 0, "keep");
    b[13] = 3;
    assert!(Request::decode(&b, 1).is_err());
}
#[test]
fn the_lists_have_an_end() {
    let apps = |n| Answer::Choose {
        apps: (0..n).map(choice).collect(),
        more: false,
        unsaved: None,
    };
    assert!(apps(CHOICES + 1).encode(1).is_err());
    assert!(apps(0).encode(1).is_err());
    let mut b = apps(CHOICES).encode(1).unwrap();
    // One more on the wire, complete.
    assert_eq!(b[15], CHOICES as u8);
    b[15] += 1;
    let row = (b.len() - 16) / CHOICES;
    b.extend_from_within(b.len() - row..);
    assert!(Answer::decode(&b).is_err());
}
#[test]
fn the_message_for_too_many_connections_is_no_answer() {
    assert!(Answer::decode(sumi_proto::app::tool::BUSY).is_err());
}
#[test]
fn a_long_text_is_cut_and_still_answered() {
    let a = Answer::Broken {
        reason: "é".repeat(200),
    };
    let short = Answer::Broken {
        reason: "é".repeat(127),
    };
    assert_eq!(Answer::decode(&a.encode(1).unwrap()), Ok((1, short)));
}
