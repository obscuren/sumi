//! The maintenance and status command lines (plan 6I-6).
use super::*;

fn parsed(s: &str) -> Option<Command> {
    let a = KURA.parse(s.split_whitespace().map(str::to_string)).ok()?;
    parse(&a)
}

#[test]
fn status_reads_a_file_the_public_state_or_the_approved_report() {
    assert!(matches!(parsed("status notes.txt"), Some(Command::Integrity(p)) if p == "notes.txt"));
    assert!(matches!(parsed("status"), Some(Command::Health)));
    let Some(Command::Manage(q)) = parsed("status --details") else {
        panic!("details")
    };
    assert_eq!(q, Request::new(Op::PoolStatus));
    let empty = KURA
        .parse(["status".into(), String::new()].into_iter())
        .unwrap();
    assert!(parse(&empty).is_none());
    for s in [
        "status x y",
        "status x --details",
        "status --list",
        "status -f",
        "check --details",
        "usage --details",
        "check x",
        "check --list",
        "check --force",
        "scrub --force",
        "scrub list",
        "scrub resume now",
        "set copies=0 x",
        "set copies=02 x",
        "set copies=2",
        "set copies=2 /home/me",
        "set copies=1 home/../test",
        "protect",
        "protect data/x force",
        "protect data/x start -f",
        "protect data/x --list",
        "protect ../secret",
        "protect data/../x",
        "set copies=2 home/",
    ] {
        assert!(parsed(s).is_none(), "{s}");
    }
}

#[test]
fn maintenance_commands_have_exact_scope() {
    let help = KURA.help();
    for row in [
        "status [PATH]",
        "status --details",
        "check",
        "scrub [ACTION]",
        "set copies=1|2 VOLUME",
        "protect VOLUME [ACTION]",
    ] {
        assert!(help.contains(row), "{row}");
    }
    for (s, op, name, value) in [
        ("check", Op::Check, "", 0),
        ("scrub", Op::Scrub, "", 1),
        ("scrub start", Op::Scrub, "", 1),
        ("scrub pause", Op::Scrub, "", 2),
        ("scrub resume", Op::Scrub, "", 3),
        ("scrub cancel", Op::Scrub, "", 4),
        ("set copies=1 home/me", Op::Copies, "home/me", 1),
        ("set copies=2 data/docs", Op::Copies, "data/docs", 2),
        ("protect data/docs", Op::Protection, "data/docs", 0),
        ("protect data/docs preview", Op::Protection, "data/docs", 0),
        ("protect data/docs start", Op::Protect, "data/docs", 1),
        ("protect data/docs pause", Op::Protect, "data/docs", 2),
        ("protect data/docs resume", Op::Protect, "data/docs", 3),
        ("protect data/docs cancel", Op::Protect, "data/docs", 4),
        // A bare name is a data volume, as in `volume limit NAME`.
        ("set copies=2 docs", Op::Copies, "data/docs", 2),
        ("protect docs", Op::Protection, "data/docs", 0),
        ("protect docs start", Op::Protect, "data/docs", 1),
        ("protect home/me pause", Op::Protect, "home/me", 2),
        // The system file volumes keep their bare names, as in `snap`.
        ("set copies=2 var", Op::Copies, "var", 2),
        ("set copies=2 etc", Op::Copies, "etc", 2),
        ("protect usr", Op::Protection, "usr", 0),
        ("protect applications start", Op::Protect, "applications", 1),
        ("set copies=1 home/x", Op::Copies, "home/x", 1),
    ] {
        let Some(Command::Manage(q)) = parsed(s) else {
            panic!("{s}")
        };
        let mut expected = Request::new(op);
        expected.volume = name.into();
        expected.value = value;
        assert_eq!(q, expected, "{s}");
        assert!(q.op.maintenance());
    }
}

/// Every maintenance request the command sends decodes on the server unchanged, and its
/// approval target is exactly what privd parses back (`Request::from_target`), so the
/// request kurafsd prepared is the one the command then sends. The public state, the
/// revision and a check's polls go on the caller's /home connection and are never targets.
#[test]
fn every_request_decodes_on_the_server_and_round_trips_through_privd() {
    for s in [
        "status --details",
        "check",
        "scrub",
        "scrub pause",
        "set copies=2 data/docs",
        "protect data/docs",
        "protect data/docs cancel",
    ] {
        let Some(Command::Manage(mut q)) = parsed(s) else {
            panic!("{s}")
        };
        if q.op.changes() {
            q.revision = 41;
            q.nonce = 7;
        }
        let mut b = [0; 4096];
        let n = q.encode(&mut b).unwrap();
        assert_eq!(Request::decode(&b[..n]), Ok(q.clone()), "{s}");
        assert_eq!(
            Request::from_target(q.op.action(), &q.target()),
            Ok(q),
            "{s}"
        );
    }
    let mut poll = Request::new(Op::Check);
    poll.value = 99;
    for q in [Request::new(Op::Health), Request::new(Op::PoolStatus), poll] {
        let mut b = [0; 4096];
        let n = q.encode(&mut b).unwrap();
        assert_eq!(Request::decode(&b[..n]), Ok(q.clone()));
    }
    let health = Request::new(Op::Health);
    assert!(Request::from_target(health.op.action(), &health.target()).is_err());
}

/// `snap`, `set` and `protect` share one volume rule: the system volumes and
/// any name with a `/` stay as given, a bare NAME is `data/NAME`.
#[test]
fn bare_names_map_alike_for_snap_and_maintenance() {
    for (name, full) in [
        ("var", "var"),
        ("etc", "etc"),
        ("usr", "usr"),
        ("applications", "applications"),
        ("sys", "sys"),
        ("docs", "data/docs"),
        ("data/docs", "data/docs"),
        ("home/x", "home/x"),
    ] {
        assert_eq!(volume_name(name), full, "{name}");
        let Some(Command::Manage(q)) = parsed(&format!("set copies=2 {name}")) else {
            panic!("{name}")
        };
        assert_eq!(q.volume, full, "set {name}");
        // `snap NAME` saves that volume only when it is a named one; a bare
        // data name is a label for the caller's home.
        let Some(Command::Manage(s)) = parsed(&format!("snap {name}")) else {
            panic!("snap {name}")
        };
        if full == name {
            assert_eq!(
                (s.volume.as_str(), s.label.as_str()),
                (name, ""),
                "snap {name}"
            );
        } else {
            assert_eq!(
                (s.volume.as_str(), s.label.as_str()),
                ("", name),
                "snap {name}"
            );
        }
    }
}
