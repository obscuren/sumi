use super::*;

const ACTION: &str = "kura.maintenance";

#[test]
fn status_is_a_versioned_pool_query() {
    // op, version, empty volume and label, then the five numeric fields.
    let mut b = [0; HEADER_LEN + 4 + 5 * 8];
    Header::new(MANAGE).encode(&mut b).unwrap();
    b[HEADER_LEN..HEADER_LEN + 2].copy_from_slice(&[14, 1]);
    let q = Request::decode(&b).unwrap();
    assert_eq!(q.target(), "status:::0:0:0:0:0");
    assert_eq!(Request::from_target(ACTION, &q.target()), Ok(q));
}

fn valid(op: Op, volume: &str, value: u64) -> Request {
    let mut q = Request::new(op);
    q.volume = volume.into();
    q.value = value;
    if matches!(op, Op::Scrub | Op::Protect | Op::Copies) {
        q.revision = 42;
        q.nonce = 56;
    }
    q
}

fn requests() -> [Request; 7] {
    [
        valid(Op::PoolStatus, "", 0),
        valid(Op::Check, "", 0),
        valid(Op::Check, "", u64::MAX),
        valid(Op::Scrub, "", 1),
        valid(Op::Copies, "data/test", 2),
        valid(Op::Protect, "home/test", 3),
        valid(Op::Protection, "home/test", 0),
    ]
}

#[test]
fn existing_tags_and_prepared_maintenance_requests_round_trip() {
    let mut b = [0; MAX];
    let old = Request::new(Op::Usage);
    let len = old.encode(&mut b).unwrap();
    assert_eq!(len, HEADER_LEN + 3 + 5 * 8);
    assert_eq!(Op::Purge as u8, 13);
    for (tag, op) in OPS.into_iter().enumerate() {
        assert_eq!(op as usize, tag);
        // 21..25: `kura system` (6L-3), appended after the public state.
        assert_eq!(
            op.maintenance(),
            (14..20).contains(&tag) || (21..25).contains(&tag)
        );
        assert_eq!(op.system(), (21..25).contains(&tag));
        assert_eq!(op.public(), tag == 20);
        assert_eq!(op.versioned(), tag >= 14);
    }
    for q in requests() {
        assert!(q.op.maintenance());
        assert_eq!(q.op.action(), ACTION);
        assert_eq!(q.op.changes(), q.nonce != 0);
        let target = q.target();
        assert_eq!(Request::from_target(ACTION, &target), Ok(q.clone()));
        let grant = crate::privilege::Request {
            action: ACTION,
            target: &target,
        };
        let len = grant.encode(&mut b).unwrap();
        assert_eq!(crate::privilege::Request::decode(&b[..len]), Ok(grant));
        assert_eq!(
            Request::from_target("kura.volume", &target),
            Err(BAD_MESSAGE)
        );
        assert_eq!(
            Request::from_target(ACTION, &format!("{target}0")),
            Err(BAD_MESSAGE)
        );
        let p = Prepare {
            uid: 1000,
            app: 9,
            pid: 11,
            request: q,
        };
        let n = p.encode(&mut b).unwrap();
        assert_eq!(Prepare::decode(&b[..n]), Ok(p.clone()));
        b[HEADER_LEN + 4 + 8 + 8 + 1] = 2;
        assert_eq!(Prepare::decode(&b[..n]), Err(BAD_MESSAGE));
        let q = p.request;
        let n = q.encode(&mut b).unwrap();
        assert_eq!(Request::decode(&b[..n]), Ok(q));
        for end in 0..n {
            assert_eq!(Request::decode(&b[..end]), Err(BAD_MESSAGE));
        }
        assert_eq!(Request::decode(&b[..=n]), Err(BAD_MESSAGE));
        b[HEADER_LEN + 1] = 0;
        assert_eq!(Request::decode(&b[..n]), Err(BAD_MESSAGE));
        b[HEADER_LEN] = OPS.len() as u8;
        b[HEADER_LEN + 1] = 1;
        assert_eq!(Request::decode(&b[..n]), Err(BAD_MESSAGE));
    }
    assert_eq!(
        Request::from_target(ACTION, &old.target()),
        Err(BAD_MESSAGE)
    );
}

fn malformed(q: Request) {
    assert_eq!(q.encode(&mut [0; MAX]), Err(BAD_MESSAGE), "{q:?}");
    assert_eq!(Request::from_target(ACTION, &q.target()), Err(BAD_MESSAGE));
}

#[test]
fn maintenance_rejects_spare_fields_and_unbound_changes() {
    for q in requests() {
        malformed(Request {
            label: "extra".into(),
            ..q.clone()
        });
        malformed(Request {
            warning: 1,
            ..q.clone()
        });
        malformed(Request {
            cursor: 1,
            revision: 1,
            ..q.clone()
        });
        let mut b = [0; MAX];
        let n = q.encode(&mut b).unwrap();
        b[n - 1] = 1; // change the on-wire cursor alone
        assert_eq!(Request::decode(&b[..n]), Err(BAD_MESSAGE));
        if q.op.changes() {
            malformed(Request {
                nonce: 0,
                ..q.clone()
            });
            malformed(Request {
                revision: 0,
                ..q.clone()
            });
        } else {
            malformed(Request {
                nonce: 1,
                revision: 2,
                ..q.clone()
            });
        }
        let wrong = if q.volume.is_empty() { "home/user" } else { "" };
        malformed(Request {
            volume: wrong.into(),
            ..q
        });
    }
    malformed(valid(Op::PoolStatus, "", 1));
    malformed(valid(Op::Protection, "data/test", 2));
    malformed(valid(Op::Copies, "home/../data", 1));
    for n in [0, 3, u64::MAX] {
        malformed(valid(Op::Copies, "data/test", n));
    }
}

#[test]
fn approval_descriptions_distinguish_each_control_and_copy_direction() {
    for (control, verb) in [
        (Control::Start, "start"),
        (Control::Pause, "pause"),
        (Control::Resume, "resume"),
        (Control::Cancel, "cancel"),
    ] {
        let n = control as u64;
        assert_eq!(Control::try_from(n), Ok(control));
        for (q, object) in [
            (valid(Op::Scrub, "", n), "pool scrub"),
            (valid(Op::Protect, "data/test", n), "data/test"),
        ] {
            assert_eq!(q.validate(), Ok(()));
            let text = q.description();
            assert!(text.starts_with(verb), "{text}");
            assert!(text.contains(object), "{text}");
        }
    }
    for n in [0, 5, u64::MAX] {
        malformed(valid(Op::Scrub, "", n));
        malformed(valid(Op::Protect, "data/test", n));
    }
    for n in [1, 2] {
        let q = valid(Op::Copies, "data/test", n);
        assert_eq!(q.validate(), Ok(()));
        assert!(q.description().contains(&format!("copies={n}")));
    }
}

fn report(poll: u64, text: &str) -> Page {
    Page {
        revision: 15,
        next: 0,
        row: Row::Report {
            poll,
            text: text.into(),
        },
    }
}

#[test]
fn reports_are_single_line_bounded_and_management_only() {
    let mut b = [0; MAX];
    for poll in [0, u64::MAX] {
        let page = report(poll, &"a".repeat(REPORT_MAX));
        let n = page.encode(&mut b).unwrap();
        assert_eq!(Page::decode(&b[..n]), Ok(page.clone()));
        assert_eq!(Page::decode(&b[..n - 1]), Err(BAD_MESSAGE));
        assert_eq!(Page::decode(&b[..=n]), Err(BAD_MESSAGE));
        b[n - 1] = b'\n';
        assert_eq!(Page::decode(&b[..n]), Err(BAD_MESSAGE));
        b[n - 1] = b'a';
        b[HEADER_LEN + 8] = 1; // nonzero next
        assert_eq!(Page::decode(&b[..n]), Err(BAD_MESSAGE));
        b[HEADER_LEN + 8] = 0;
        b[HEADER_LEN + 17] = 2; // unsupported report version
        assert_eq!(Page::decode(&b[..n]), Err(BAD_MESSAGE));
        b[HEADER_LEN + 17] = 1;
        Header::new(VERSIONS).encode(&mut b).unwrap();
        assert_eq!(VersionPage::decode(&b[..n]), Err(BAD_MESSAGE));
        assert_eq!(VersionPage(page.clone()).encode(&mut b), Err(BAD_MESSAGE));
        assert_eq!(Page { next: 1, ..page }.encode(&mut b), Err(BAD_MESSAGE));
    }
    for text in [
        "",
        "  ",
        "row\nbreak",
        "a\x7fb",
        "a\u{2028}b",
        &"a".repeat(REPORT_MAX + 1),
    ] {
        assert_eq!(report(0, text).encode(&mut b), Err(BAD_MESSAGE));
    }
}
