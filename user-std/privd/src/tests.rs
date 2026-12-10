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
        Ok(Wanted::SetPassword("guest".into()))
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
        Wanted::SetPassword("guest".into()).words(),
        "set the password of guest"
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
    p.granted(&test, Some(&session(2, 4)), &restart, &ask.rule, SECOND);
    assert!(matches!(
        p.decide(&test, Some(&session(2, 4)), &restart, 2 * SECOND),
        Decision::Remembered(_)
    ));
    // Another session is another app.
    let elsewhere = who(1000, &[ADMIN], 79);
    assert!(matches!(
        p.decide(&elsewhere, Some(&session(3, 5)), &restart, 2 * SECOND),
        Decision::Ask(_)
    ));
    assert!(matches!(
        p.decide(&test, Some(&session(2, 4)), &restart, 400 * SECOND),
        Decision::Ask(_)
    ));
    // Task 5 review M2: keyed by the requester's app and uid. A later session that has the
    // same number (a `logind` restarted) is another app; another user in the app is not
    // covered either.
    let later = who(1000, &[ADMIN], 78);
    assert!(matches!(
        p.decide(&later, Some(&session(2, 4)), &restart, 2 * SECOND),
        Decision::Ask(_)
    ));
    let other = who(1001, &[ADMIN], 77);
    assert!(matches!(
        p.decide(&other, Some(&session(2, 4)), &restart, 2 * SECOND),
        Decision::Ask(_)
    ));
    // Not in a session: never remembered.
    p.granted(&test, None, &restart, &ask.rule, SECOND);
    assert!(matches!(
        p.decide(&test, None, &restart, 2 * SECOND),
        Decision::Ask(_)
    ));

    let mut t = privilege(TESTCONF);
    let Decision::Ask(ask) = t.decide(&test, Some(&session(2, 4)), &restart, 0) else {
        panic!("asks first");
    };
    t.granted(&test, Some(&session(2, 4)), &restart, &ask.rule, SECOND);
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
        outcome_line(
            &Wanted::RunAsRoot("devctl".into()),
            "test",
            &Outcome::Withdrawn
        ),
        "run-as-root devctl for test: withdrawn (the requester left)"
    );
    assert_eq!(
        outcome_line(&restart, "test", &Outcome::Failed("devd: closed".into())),
        "devices.restart i8042 for test: failed (devd: closed)"
    );
}

/// `sudo`'s program (phase 7.7 Task 4): a bare name is `/bin`'s (the system image's programs);
/// a path must be below `/bin/`, `/sys/` or `/boot/` with no `..`, `.` or empty part (task 5
/// review M4: `privd`'s view holds its admin paths too, which it must never open as a program
/// for someone).
#[test]
fn program_path_takes_bin_sys_and_boot() {
    assert_eq!(program_path("ls").as_deref(), Some("/bin/ls"));
    assert_eq!(program_path("devctl").as_deref(), Some("/bin/devctl"));
    for kept in [
        "/bin/ls",
        "/sys/bin/ls",
        "/sys/lib/libc.so",
        "/boot/bin/devctl",
        "/boot/bin/hello",
    ] {
        assert_eq!(program_path(kept).as_deref(), Some(kept), "{kept}");
    }
    for bad in [
        "/admin/accounts/admin",
        "/admin/devices",
        "/admin/x",
        "/boot/../admin/devices",
        "/boot/bin/../../admin/sessions",
        "/bin/../x",
        "/bin/../admin/devices",
        "/sys/../admin/devices",
        "/sys/./bin/ls",
        "/bin//ls",
        "/bin/",
        "/sys/bin/",
        "/tmp/x",
        "/boot",
        "/bin",
        "/sys",
        "/binx/ls",
        "/system/x",
        "",
        "bin/hello",
        "..",
        ".",
    ] {
        assert_eq!(program_path(bad), None, "{bad}");
    }
}

/// Task 5 review M3: a `RUN_AS_ROOT`'s start-up message is read before any box is shown; one
/// that does not decode, or is not text, is refused at once (the handles go back).
#[test]
fn startup_read_before_the_box() {
    let startup = sumi_proto::startup::Startup {
        args: vec![b"hello", b"-x"],
        env: vec![(b"HOME", b"/home/test")],
        cwd: b"/home/test",
        terminal: 0,
    };
    let mut bytes = vec![0u8; startup.encoded_len()];
    let n = startup.encode(&mut bytes).unwrap();
    let parts = startup_parts(&bytes[..n]).unwrap();
    assert_eq!(parts.args, ["-x"]);
    assert_eq!(parts.env, [("HOME".to_string(), "/home/test".to_string())]);
    assert_eq!(parts.cwd, "/home/test");
    assert_eq!(startup_parts(&[0xFF; 7]), None);
    let not_text = sumi_proto::startup::Startup {
        args: vec![b"hello", &[0xFF, 0xFE]],
        env: vec![],
        cwd: b"/",
        terminal: 0,
    };
    let mut bytes = vec![0u8; not_text.encoded_len()];
    let n = not_text.encode(&mut bytes).unwrap();
    assert_eq!(startup_parts(&bytes[..n]), None);
}

/// Final review I2: names the policy uses that could not be looked up (no `accountd` when
/// `privd` started) are looked up again, at most once every `NAMES_RETRY_NS`, until found;
/// meanwhile their lines match nobody, and each stretch of failures is logged once.
#[test]
fn names_found_late() {
    let mut p = Privilege::new(sumi_policy::parse(TESTCONF).unwrap());
    let test = who(1000, &[ADMIN], 77);
    let restart = Wanted::Restart("i8042".into());
    assert_eq!(p.decide(&test, None, &restart, 0), Decision::Refused);
    let none = BTreeMap::new();
    // Due at once, then not again until the retry time.
    let (users, groups) = p.names_due(0).expect("due at start");
    assert!(users.is_empty());
    assert_eq!(groups, ["admin"]);
    assert_eq!(p.names_due(1), None);
    assert_eq!(
        p.names_found(&none, &none),
        Some(Names::Missing(vec!["group admin".to_string()]))
    );
    assert_eq!(p.names_due(NAMES_RETRY_NS - 1), None);
    assert!(p.names_due(NAMES_RETRY_NS).is_some());
    // The same failure again: not logged again.
    assert_eq!(p.names_found(&none, &none), None);
    assert_eq!(p.decide(&test, None, &restart, 0), Decision::Refused);
    // Found: logged once, and the policy decides again.
    assert!(p.names_due(2 * NAMES_RETRY_NS).is_some());
    let admin = BTreeMap::from([("admin".to_string(), ADMIN)]);
    assert_eq!(p.names_found(&none, &admin), Some(Names::AllFound));
    assert!(matches!(
        p.decide(&test, None, &restart, 0),
        Decision::Ask(_)
    ));
    // Nothing is due once every name is found.
    assert_eq!(p.names_due(10 * NAMES_RETRY_NS), None);
    // A policy found whole at start logs nothing at all.
    let mut q = Privilege::new(sumi_policy::parse(TESTCONF).unwrap());
    assert!(q.names_due(0).is_some());
    assert_eq!(q.names_found(&none, &admin), None);
}

/// Ruling T5-I1: one request waits for an answer per session (per requester's app). A second
/// from that app is `BUSY` while another session's still gets its box; the first one's
/// connection closing cancels it (its token comes back), but it keeps the app's place until
/// its worker is done.
#[test]
fn one_pending_request_per_session() {
    let mut pending: Pending<&str> = Pending::default();
    assert_eq!(pending.admit(7, 100, "first"), Ok(()));
    // The same session, on the same connection or another: refused.
    assert_eq!(
        pending.admit(7, 100, "again"),
        Err(("again", sumi_proto::BUSY))
    );
    assert_eq!(
        pending.admit(7, 101, "other"),
        Err(("other", sumi_proto::BUSY))
    );
    // Another session still gets a box.
    assert_eq!(pending.admit(8, 200, "theirs"), Ok(()));
    assert_eq!(pending.len(), 2);
    // The first requester goes away: its request is cancelled, its place kept.
    assert_eq!(pending.closed(100), vec!["first"]);
    assert_eq!(pending.closed(100), Vec::<&str>::new());
    assert_eq!(
        pending.admit(7, 102, "later"),
        Err(("later", sumi_proto::BUSY))
    );
    // Its worker is done: the session may ask again.
    assert_eq!(pending.done(7), None);
    assert_eq!(pending.admit(7, 102, "later"), Ok(()));
    // A request done before its connection closed gives its token back for the caller.
    assert_eq!(pending.done(8), Some("theirs"));
    assert_eq!(pending.closed(200), Vec::<&str>::new());
}

fn set_password(name: &str, txid: u32) -> Vec<u8> {
    use sumi_proto::accounts::SetPassword;
    let mut buf = vec![0u8; 512];
    let n = SetPassword { name, new: b"new" }.encode(&mut buf).unwrap();
    buf.truncate(n);
    sumi_proto::header::set_txid(&mut buf, txid).unwrap();
    buf
}

/// Ruling T5-I2: the grant for `accounts.change guest` is "set the password of guest", once.
/// Any other request, or another user's password, is `AccessDenied` and does not spend it; a
/// failed change leaves it usable; one that succeeded spends it.
#[test]
fn password_grant_is_one_set_password() {
    use sumi_proto::accounts::{AddUser, SetGroups, User};
    let denied = sumi_proto::from_error(sumi_abi::Error::AccessDenied);
    let mut g = PasswordGrant::new("guest");
    assert_eq!(g.request(&set_password("root", 1)), Err(denied));
    let mut buf = vec![0u8; 512];
    let n = SetGroups {
        name: "guest",
        groups: vec!["admin"],
    }
    .encode(&mut buf)
    .unwrap();
    assert_eq!(g.request(&buf[..n]), Err(denied));
    let n = AddUser {
        user: User {
            name: "backdoor",
            uid: 2000,
            gid: 2000,
            full_name: "",
            home: "/home/backdoor",
            shell: "/bin/sh",
        },
    }
    .encode(&mut buf)
    .unwrap();
    assert_eq!(g.request(&buf[..n]), Err(denied));
    assert_eq!(g.request(b"\x00"), Err(sumi_proto::BAD_MESSAGE));
    // Guest's: forwarded; a second while it is on its way is `BUSY`.
    assert_eq!(g.request(&set_password("guest", 2)), Ok(()));
    assert_eq!(g.request(&set_password("guest", 3)), Err(sumi_proto::BUSY));
    // It failed: usable again.
    g.answered(sumi_proto::BAD_MESSAGE);
    assert_eq!(g.request(&set_password("guest", 4)), Ok(()));
    g.answered(sumi_proto::OK);
    // Spent.
    assert_eq!(g.request(&set_password("guest", 5)), Err(denied));
    assert!(g.spent());
}

/// Phase 7.5b Task 6 (spec §5.1, invariant P7): the requester's terminal marks reach the
/// child: `sudo` puts its own in the start-up message, `privd` reads them with the rest.
#[test]
fn marks_passed_to_the_child() {
    for marks in [0, 0b001, 0b101, 0b111] {
        let startup = sumi_proto::startup::Startup {
            args: vec![b"fude"],
            env: vec![],
            cwd: b"/",
            terminal: marks,
        };
        let mut bytes = vec![0u8; startup.encoded_len()];
        let n = startup.encode(&mut bytes).unwrap();
        assert_eq!(startup_parts(&bytes[..n]).unwrap().terminal, marks);
    }
}

/// Phase 7.7 Task 4: the one shell is `/bin/fude`, the image's (Fude left `/boot/bin`).
#[test]
fn shell_is_bin_fude() {
    assert_eq!(SHELLS, ["/bin/fude"]);
}

/// Phase 7.5b Task 6 (invariant A5): only a shell is given a `job` of its own to start its
/// programs in (a duplicate of the caller's job, which has no `APP`); any other program runs
/// with none, as before.
#[test]
fn only_shells_get_job() {
    assert!(gives_job("/bin/fude"));
    for other in [
        "/bin/devctl",
        "/bin/fude2",
        "/bin/fudex",
        "/boot/bin/fude",
        "/bin/fude/x",
        "/boot/fude",
        "fude",
        "",
    ] {
        assert!(!gives_job(other), "{other}");
    }
    // What `sudo fude` names is a shell once `privd` has made it a path.
    assert!(gives_job(&program_path("fude").unwrap()));
}
