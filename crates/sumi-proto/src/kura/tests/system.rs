//! `kura system` (6L-3): four strict, versioned maintenance requests under
//! `kura.maintenance`, and their one strict row.
use super::*;

const ACTION: &str = "kura.maintenance";
const STAGED: &str = "system/b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2";

fn request(op: Op, volume: &str) -> Request {
    let mut q = Request::new(op);
    q.volume = volume.into();
    if op.changes() {
        q.revision = 42;
        q.nonce = 56;
    }
    q
}

fn requests() -> [Request; 5] {
    [
        request(Op::Systems, ""),
        request(Op::SystemTry, "sys"),
        request(Op::SystemTry, STAGED),
        request(Op::SystemKeep, ""),
        request(Op::SystemDiscard, ""),
    ]
}

fn malformed(q: Request) {
    assert_eq!(q.encode(&mut [0; MAX]), Err(BAD_MESSAGE), "{q:?}");
    assert_eq!(
        Request::from_target(ACTION, &q.target()),
        Err(BAD_MESSAGE),
        "{q:?}"
    );
}

#[test]
fn system_requests_are_versioned_maintenance_under_one_approval() {
    let tags = [
        (Op::Systems, 21, "system-list", false),
        (Op::SystemTry, 22, "system-try", true),
        (Op::SystemKeep, 23, "system-keep", true),
        (Op::SystemDiscard, 24, "system-discard", true),
    ];
    for (op, tag, verb, changes) in tags {
        assert_eq!(op as u8, tag);
        assert_eq!(OPS[usize::from(tag)], op);
        assert!(op.maintenance() && op.system() && op.versioned());
        assert!(!op.public());
        assert_eq!(op.action(), ACTION);
        assert_eq!(op.verb(), verb);
        assert_eq!(op.changes(), changes);
    }
    let mut b = [0; MAX];
    for q in requests() {
        let target = q.target();
        assert_eq!(Request::from_target(ACTION, &target), Ok(q.clone()));
        // Never under another action, never with a spare byte.
        for other in ["kura.volume", "kura.usage", "kura.snap", "kura.health"] {
            assert_eq!(Request::from_target(other, &target), Err(BAD_MESSAGE));
        }
        assert_eq!(
            Request::from_target(ACTION, &format!("{target}0")),
            Err(BAD_MESSAGE)
        );
        let n = q.encode(&mut b).unwrap();
        assert_eq!(b[HEADER_LEN], q.op as u8);
        assert_eq!(b[HEADER_LEN + 1], 1, "versioned");
        assert_eq!(Request::decode(&b[..n]), Ok(q.clone()));
        for end in 0..n {
            assert_eq!(Request::decode(&b[..end]), Err(BAD_MESSAGE));
        }
        assert_eq!(Request::decode(&b[..=n]), Err(BAD_MESSAGE));
        b[HEADER_LEN + 1] = 2;
        assert_eq!(Request::decode(&b[..n]), Err(BAD_MESSAGE));
        let p = Prepare {
            uid: 1000,
            app: 9,
            pid: 11,
            request: q.clone(),
        };
        let n = p.encode(&mut b).unwrap();
        assert_eq!(Prepare::decode(&b[..n]), Ok(p));
        assert!(!q.description().is_empty());
    }
    assert!(requests()[2].description().contains(STAGED));
}

#[test]
fn system_requests_refuse_every_spare_or_unbound_field() {
    for q in requests() {
        malformed(Request {
            value: 1,
            ..q.clone()
        });
        malformed(Request {
            label: "x".into(),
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
                revision: 1,
                ..q.clone()
            });
        }
        let wrong = if q.volume.is_empty() { "sys" } else { "" };
        malformed(Request {
            volume: wrong.into(),
            ..q
        });
    }
    // `try` names only a system: `sys` or `system/` and 32 lowercase hex.
    for bad in [
        "usr",
        "home/me",
        "data/x",
        "system",
        "system/",
        "system/B2B2B2B2B2B2B2B2B2B2B2B2B2B2B2B2",
        "system/b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b",
        "system/b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b",
        "system/b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2bg",
        "sys/b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2",
    ] {
        assert!(!system_name(bad), "{bad}");
        malformed(request(Op::SystemTry, bad));
    }
    assert!(system_name("sys") && system_name(STAGED));
}

/// A row whose check is the one its flags allow: not checked for the
/// default or an unusable system, else compatible.
fn row(name: &str, uuid: u8, default: bool, trial: SystemTrial, usable: bool) -> SystemRow {
    SystemRow {
        name: name.into(),
        uuid: [uuid; 16],
        default,
        trial,
        usable,
        check: checked(default, usable),
    }
}

fn checked(default: bool, usable: bool) -> SystemCheck {
    if default || !usable {
        SystemCheck::NotChecked
    } else {
        SystemCheck::Compatible
    }
}

fn page(systems: Vec<SystemRow>, more: u32) -> Page {
    Page {
        revision: 9,
        next: 0,
        row: Row::Systems { systems, more },
    }
}

fn listed() -> Vec<SystemRow> {
    let mut started = row(STAGED, 2, false, SystemTrial::Consumed, true);
    started.check = SystemCheck::Arch;
    alloc::vec![
        row("sys", 1, true, SystemTrial::None, true),
        started,
        row("system/old", 3, false, SystemTrial::None, false),
    ]
}

#[test]
fn the_systems_row_round_trips_with_pinned_bytes() {
    let mut b = [0; MAX];
    let p = page(listed(), 0);
    let n = p.encode(&mut b).unwrap();
    assert_eq!(Page::decode(&b[..n]), Ok(p.clone()));
    // revision, next, tag 7, version 1, count, more, then per row: name,
    // uuid, flags (1 default, 2 armed, 4 consumed, 8 usable), check (6L-3b).
    let body = &b[HEADER_LEN..n];
    assert_eq!(
        &body[..16],
        &[9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    assert_eq!(&body[16..23], &[7, 1, 3, 0, 0, 0, 0]);
    assert_eq!(&body[23..27], &[3, b's', b'y', b's']);
    assert_eq!(&body[27..43], &[1; 16]);
    assert_eq!(body[43], 1 | 8);
    assert_eq!(body[44], 0, "the default is not checked");
    assert_eq!(body[45 + 1 + STAGED.len() + 16], 4 | 8);
    assert_eq!(body[45 + 1 + STAGED.len() + 17], 5, "another architecture");
    assert_eq!(body[n - HEADER_LEN - 2], 0, "unusable");
    assert_eq!(body[n - HEADER_LEN - 1], 0, "not checked");
    for end in 0..n {
        assert_eq!(Page::decode(&b[..end]), Err(BAD_MESSAGE));
    }
    assert_eq!(Page::decode(&b[..=n]), Err(BAD_MESSAGE));
    // Every flag byte but the defined combinations is malformed.
    let flags = HEADER_LEN + 43;
    for f in 0..=255u8 {
        let mut c = b;
        c[flags] = f;
        // Undefined bits, armed and consumed at once, and any trial bit (a
        // second trial beside the consumed row below) are malformed, and so
        // is a usable row that is not the default with its check unset.
        let ok = f & !(1 | 8) == 0 && f != 8;
        assert_eq!(Page::decode(&c[..n]).is_ok(), ok, "flags {f:#x}");
    }
    // Every check byte: defined ones on a usable, non-default row, and
    // nothing but not checked on the default.
    let started = HEADER_LEN + 45 + 1 + STAGED.len() + 17;
    for byte in 0..=255u8 {
        let mut c = b;
        c[started] = byte;
        assert_eq!(
            Page::decode(&c[..n]).is_ok(),
            (1..=9).contains(&byte),
            "{byte}"
        );
        let mut c = b;
        c[HEADER_LEN + 44] = byte;
        assert_eq!(Page::decode(&c[..n]).is_ok(), byte == 0, "{byte}");
    }
    let all = [
        SystemCheck::NotChecked,
        SystemCheck::Compatible,
        SystemCheck::NoManifest,
        SystemCheck::Unreadable,
        SystemCheck::Malformed,
        SystemCheck::Arch,
        SystemCheck::Format,
        SystemCheck::UnknownFeatures,
        SystemCheck::MissingFeatures,
        SystemCheck::Data,
    ];
    for (byte, check) in all.into_iter().enumerate() {
        assert_eq!(check as usize, byte);
        assert_eq!(SystemCheck::from_byte(byte as u8), Some(check));
        assert_eq!(check.refuses(), byte >= 2);
    }
    assert_eq!(SystemCheck::from_byte(10), None);
    // Management only, never paginated, never another version.
    let mut c = b;
    c[HEADER_LEN + 17] = 2;
    assert_eq!(Page::decode(&c[..n]), Err(BAD_MESSAGE));
    c = b;
    c[HEADER_LEN + 8] = 1;
    assert_eq!(Page::decode(&c[..n]), Err(BAD_MESSAGE));
    assert_eq!(
        Page {
            next: 1,
            ..p.clone()
        }
        .encode(&mut b),
        Err(BAD_MESSAGE)
    );
    assert_eq!(VersionPage(p.clone()).encode(&mut b), Err(BAD_MESSAGE));
    let n = p.encode(&mut b).unwrap();
    Header::new(VERSIONS).encode(&mut b).unwrap();
    assert_eq!(VersionPage::decode(&b[..n]), Err(BAD_MESSAGE));
    // Empty, and full with a count of the rest.
    let empty = page(Vec::new(), 0);
    let n = empty.encode(&mut b).unwrap();
    assert_eq!(Page::decode(&b[..n]), Ok(empty));
    let full: Vec<_> = (1..=SYSTEMS_MAX as u8)
        .map(|i| row(STAGED, i, i == 1, SystemTrial::None, true))
        .collect();
    let p = page(full, 3);
    let n = p.encode(&mut b).unwrap();
    assert_eq!(Page::decode(&b[..n]), Ok(p));
}

#[test]
fn the_systems_row_refuses_every_contradiction() {
    let bad = |systems: Vec<SystemRow>, more: u32| {
        let p = page(systems, more);
        assert_eq!(p.encode(&mut [0; MAX]), Err(BAD_MESSAGE), "{p:?}");
    };
    let mut two_defaults = listed();
    two_defaults[2].default = true;
    bad(two_defaults, 0);
    let mut two_trials = listed();
    two_trials[2].trial = SystemTrial::Armed;
    bad(two_trials, 0);
    let mut default_trial = listed();
    default_trial[0].trial = SystemTrial::Armed;
    default_trial[1].trial = SystemTrial::None;
    bad(default_trial, 0);
    let mut twin = listed();
    twin[2].uuid = twin[0].uuid;
    bad(twin, 0);
    let mut zero = listed();
    zero[2].uuid = [0; 16];
    bad(zero, 0);
    // The check contradicting the row: a checked default or unusable
    // system, an unchecked usable one (6L-3b).
    for (at, check) in [
        (0, SystemCheck::Compatible),
        (0, SystemCheck::NoManifest),
        (2, SystemCheck::Compatible),
        (2, SystemCheck::Arch),
        (1, SystemCheck::NotChecked),
    ] {
        let mut wrong = listed();
        wrong[at].check = check;
        bad(wrong, 0);
    }
    for name in ["home/../x", "a//b", "/sys", &"a".repeat(65), "sp ace"] {
        let mut named = listed();
        named[2].name = name.into();
        bad(named, 0);
    }
    // No name: a pointer to no volume, or a name the row cannot carry, on
    // any row (selected or not, usable or not).
    for at in [0, 2] {
        for usable in [false, true] {
            let mut unnamed = listed();
            unnamed[at].name.clear();
            unnamed[at].usable = usable;
            unnamed[at].check = checked(unnamed[at].default, usable);
            let ok = page(unnamed, 0);
            let mut b = [0; MAX];
            let n = ok.encode(&mut b).unwrap();
            assert_eq!(Page::decode(&b[..n]), Ok(ok));
        }
    }
    // What a row carries: request components, at most 64 bytes.
    assert!(row_carries("sys") && row_carries(STAGED) && row_carries(&"a".repeat(64)));
    let long = format!("system/{}", "a".repeat(58));
    for name in [
        "system/..",
        "./sys",
        "home/../x",
        "a//b",
        "/sys",
        "",
        &"a".repeat(65),
        &long,
    ] {
        assert!(!row_carries(name), "{name}");
    }
    assert_eq!(SYSTEMS_MAX, 8);
    // A count of the rest only with a full row; never more than full.
    bad(listed(), 1);
    let over: Vec<_> = (1..=SYSTEMS_MAX as u8 + 1)
        .map(|i| row(STAGED, i, false, SystemTrial::None, true))
        .collect();
    bad(over, 0);
}
