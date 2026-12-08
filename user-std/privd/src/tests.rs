use super::*;
use sumi_proto::sessions::SessionReply;

const SHIPPED: &str = include_str!("../../../user/conf/policy.conf");
const TESTCONF: &str = include_str!("../../../user/testconf/policy.conf");
const ADMIN: u32 = 10;
const SECOND: u64 = 1_000_000_000;

fn privilege(text: &str) -> Privilege {
    let mut policy = sumi_policy::parse(text).unwrap();
    let missing = policy.resolve(|_| None, |g| (g == "admin").then_some(ADMIN));
    assert!(missing.is_empty(), "{missing:?}");
    Privilege::new(policy)
}

fn who(uid: u32, groups: &[u32], app: u64) -> Who {
    Who {
        uid,
        gid: 1000,
        groups: groups.to_vec(),
        app,
    }
}

fn session(console: u8, number: u32) -> SessionReply {
    SessionReply {
        console,
        ticket: [console; 16],
        uid: 1000,
        session: number,
    }
}

#[test]
fn wanted_from_requests() {
    assert_eq!(
        Wanted::from_request("devices.restart", "i8042"),
        Ok(Wanted::Restart("i8042".into()))
    );
    assert_eq!(
        Wanted::from_request("accounts.change", "guest"),
        Ok(Wanted::ChangeAccount("guest".into()))
    );
    assert_eq!(
        Wanted::from_request("run-as-root", "x"),
        Err(UNSUPPORTED),
        "only RUN_AS_ROOT asks for it"
    );
    assert_eq!(Wanted::from_request("fly", "away"), Err(UNSUPPORTED));
    assert_eq!(
        Wanted::from_request("devices.restart", ""),
        Err(BAD_MESSAGE)
    );
    assert_eq!(
        Wanted::from_request("accounts.change", "Not A Name"),
        Err(BAD_MESSAGE)
    );
    let w = Wanted::RunAsRoot("devctl".into());
    assert_eq!((w.action(), w.target()), ("run-as-root", "devctl"));
    assert_eq!(w.words(), "run devctl as root");
    assert_eq!(
        Wanted::Restart("i8042".into()).words(),
        "restart the driver i8042"
    );
    assert_eq!(
        Wanted::ChangeAccount("guest".into()).words(),
        "change the account guest"
    );
}

/// Review Focus 4: the box goes on the screen of the session `logind` names for the
/// requester's app (from the kernel's stamp), never on one the request could name: a
/// `RUN_AS_ROOT` carries a `tty` of whatever console, but nothing of the request reaches the
/// choice ([`Privilege::decide`] takes none of it). Not in a session: the screen in front
/// (zeros).
#[test]
fn screen_from_session_not_request() {
    let p = privilege(SHIPPED);
    let test = who(1000, &[ADMIN], 77);
    let wanted = Wanted::RunAsRoot("devctl".into());
    match p.decide(&test, Some(&session(2, 4)), &wanted, 0) {
        Decision::Ask(ask) => {
            assert_eq!(ask.ticket, [2; 16], "the session's screen, 2");
            assert_eq!(ask.program, "session 4");
            assert_eq!(ask.action, "run devctl as root");
            assert!(ask.rule.password);
        }
        other => panic!("{other:?}"),
    }
    match p.decide(&test, None, &wanted, 0) {
        Decision::Ask(ask) => {
            assert_eq!(ask.ticket, [0; 16], "the screen in front");
            assert_eq!(ask.program, "a system service");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn policy_refuses_others() {
    let p = privilege(SHIPPED);
    let guest = who(1001, &[], 5);
    let restart = Wanted::Restart("i8042".into());
    assert_eq!(
        p.decide(&guest, Some(&session(3, 2)), &restart, 0),
        Decision::Refused
    );
    // Root is asked too, and refused when not in `admin` (N10: no uid is special).
    let root = Who {
        gid: 0,
        ..who(0, &[], 1)
    };
    assert_eq!(p.decide(&root, None, &restart, 0), Decision::Refused);
    // The primary group counts.
    let admin_primary = Who {
        gid: ADMIN,
        ..who(1002, &[], 1)
    };
    assert!(matches!(
        p.decide(&admin_primary, None, &restart, 0),
        Decision::Ask(_)
    ));
}

/// A grant remembered for a session covers that session only, and only for its time; the
/// test policy remembers nothing (ruling K24).
#[test]
fn remembered_per_session() {
    let mut p = privilege(SHIPPED);
    let test = who(1000, &[ADMIN], 77);
    let restart = Wanted::Restart("i8042".into());
    let Decision::Ask(ask) = p.decide(&test, Some(&session(2, 4)), &restart, 0) else {
        panic!("asks first");
    };
    p.granted(Some(&session(2, 4)), &restart, &ask.rule, SECOND);
    assert!(matches!(
        p.decide(&test, Some(&session(2, 4)), &restart, 2 * SECOND),
        Decision::Remembered(_)
    ));
    assert!(matches!(
        p.decide(&test, Some(&session(3, 5)), &restart, 2 * SECOND),
        Decision::Ask(_)
    ));
    assert!(matches!(
        p.decide(&test, Some(&session(2, 4)), &restart, 400 * SECOND),
        Decision::Ask(_)
    ));
    // Not in a session: never remembered.
    p.granted(None, &restart, &ask.rule, SECOND);
    assert!(matches!(
        p.decide(&test, None, &restart, 2 * SECOND),
        Decision::Ask(_)
    ));

    let mut t = privilege(TESTCONF);
    let Decision::Ask(ask) = t.decide(&test, Some(&session(2, 4)), &restart, 0) else {
        panic!("asks first");
    };
    t.granted(Some(&session(2, 4)), &restart, &ask.rule, SECOND);
    assert!(matches!(
        t.decide(&test, Some(&session(2, 4)), &restart, 2 * SECOND),
        Decision::Ask(_)
    ));
}

/// T1-M2 / ruling K4: the grant `privd` asks `devd` for counts for the requester's app, from
/// the stamp, whatever else is true.
#[test]
fn grant_counts_for_the_requesters_app() {
    let test = who(1000, &[ADMIN], 4242);
    let g = device_grant(&test, "i8042");
    assert_eq!(g.app, 4242);
    assert_eq!(g.name, "i8042");
    assert_eq!(g.action, sumi_proto::devices::ACTION_RESTART);
}

#[test]
fn log_lines() {
    let restart = Wanted::Restart("i8042".into());
    assert_eq!(
        outcome_line(&restart, "test", &Outcome::Granted(How::Password)),
        "devices.restart i8042 for test: granted (password)"
    );
    assert_eq!(
        outcome_line(&restart, "guest", &Outcome::RefusedPolicy),
        "devices.restart i8042 for guest: refused (policy)"
    );
    assert_eq!(
        outcome_line(&restart, "test", &Outcome::RefusedPassword),
        "devices.restart i8042 for test: refused (password)"
    );
    assert_eq!(
        outcome_line(&restart, "test", &Outcome::Granted(How::Remembered)),
        "devices.restart i8042 for test: granted (remembered)"
    );
    assert_eq!(
        outcome_line(
            &Wanted::RunAsRoot("devctl".into()),
            "test",
            &Outcome::Cancelled
        ),
        "run-as-root devctl for test: cancelled"
    );
    assert_eq!(
        outcome_line(&restart, "test", &Outcome::Failed("devd: closed".into())),
        "devices.restart i8042 for test: failed (devd: closed)"
    );
}

/// `sudo`'s program: a bare name is `/boot/bin`'s (`privd`'s view holds only `/boot`).
#[test]
fn programs_from_boot() {
    assert_eq!(program_path("devctl"), "/boot/bin/devctl");
    assert_eq!(program_path("/boot/bin/hello"), "/boot/bin/hello");
}
