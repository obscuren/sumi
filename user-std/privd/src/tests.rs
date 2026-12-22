use super::*;
use sumi_proto::net::Proto;
use sumi_proto::sessions::SessionReply;

const SHIPPED: &str = include_str!("../../../user/conf/policy.conf");
const TESTCONF: &str = include_str!("../../../user/testconf/policy.conf");
const ADMIN: u32 = 10;
const SECOND: u64 = 1_000_000_000;
/// What `accountd`'s `GROUPS_OF` answers for the requesters of these tests: they are all
/// still in `admin` (phase 7.6 Task 1: the group test needs the group there too, I10).
const NOW: Option<&[u32]> = Some(&[1000, ADMIN]);

/// `sudo devctl`.
fn devctl() -> Wanted {
    Wanted::run_as_root("devctl", &[]).unwrap()
}

fn privilege(text: &str) -> Privilege {
    let mut policy = sumi_policy::parse(text).unwrap();
    let missing = policy.resolve(|_| None, |g| (g == "admin").then_some(ADMIN));
    assert!(missing.is_empty(), "{missing:?}");
    Privilege::new(policy)
}

fn who(uid: u32, groups: &[u32], app: u64) -> Who {
    Who {
        image_tag: 2,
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
    let w = devctl();
    assert_eq!((w.action(), &*w.target()), ("run-as-root", "devctl"));
    assert_eq!(w.words(), "run devctl as root");
    // Phase 7.6 Task 1 (pre-flight A7): the program and the command line, both. The target
    // (the log's word) stays the program; the box shows the command line.
    let w = Wanted::run_as_root("env", &["/tmp/evil".to_string()]).unwrap();
    assert_eq!(
        w,
        Wanted::RunAsRoot {
            program: "env".into(),
            command: "env /tmp/evil".into()
        }
    );
    assert_eq!((w.action(), &*w.target()), ("run-as-root", "env"));
    assert_eq!(w.words(), "run env /tmp/evil as root");
    // Final fix wave (review I-B, ruling 76-final-B): a control or format character in an
    // argument is shown as a mark; in the program, which the log names, it is refused.
    assert_eq!(
        Wanted::run_as_root("env", &["\x1b[2J".to_string()]),
        Ok(Wanted::RunAsRoot {
            program: "env".into(),
            command: "env \u{fffd}[2J".into()
        })
    );
    for bad in ["e\x1bnv", "e\nnv", "/bin/e\u{202e}nv", "\u{200b}env"] {
        assert_eq!(Wanted::run_as_root(bad, &[]), Err(BAD_MESSAGE), "{bad:?}");
    }
    assert_eq!(
        Wanted::Restart("i8042".into()).words(),
        "restart the driver i8042"
    );
    assert_eq!(
        Wanted::SetPassword("guest".into()).words(),
        "set the password of guest"
    );
    // Phase 7.6 (spec §5.2): the three account actions, their targets as the log names them,
    // and the box's words (Global Constraints, verbatim).
    let cases: [(&str, &str, Wanted, &str); 6] = [
        (
            "accounts.add",
            "bob",
            Wanted::AddUser("bob".into()),
            "add user bob",
        ),
        (
            "accounts.remove",
            "bob",
            Wanted::RemoveUser {
                name: "bob".into(),
                files: false,
            },
            "remove user bob",
        ),
        (
            "accounts.remove",
            "bob -r",
            Wanted::RemoveUser {
                name: "bob".into(),
                files: true,
            },
            "remove user bob and his files",
        ),
        (
            "accounts.groups",
            "bob admin,video",
            Wanted::SetGroups {
                name: "bob".into(),
                groups: vec!["admin".into(), "video".into()],
            },
            "set the groups of bob to admin, video",
        ),
        (
            "accounts.groups",
            "bob admin",
            Wanted::SetGroups {
                name: "bob".into(),
                groups: vec!["admin".into()],
            },
            "set the groups of bob to admin",
        ),
        (
            "accounts.groups",
            "bob -",
            Wanted::SetGroups {
                name: "bob".into(),
                groups: vec![],
            },
            "set the groups of bob to none",
        ),
    ];
    for (action, target, wanted, words) in cases {
        let w = Wanted::from_request(action, target).unwrap();
        assert_eq!(w, wanted, "{action} {target}");
        assert_eq!((w.action(), &*w.target()), (action, target));
        assert_eq!(w.words(), words);
        assert!(w.is_account_change());
    }
    assert!(!Wanted::SetPassword("bob".into()).is_account_change());
    // Bad targets: more words, no name, a bad name, a flag that is no `-r`, a bad group,
    // an empty or doubled group, a list missing.
    for (action, target) in [
        ("accounts.add", ""),
        ("accounts.add", "Bob!"),
        ("accounts.add", "bob x"),
        ("accounts.remove", ""),
        ("accounts.remove", "bob x"),
        ("accounts.remove", "bob -r x"),
        ("accounts.remove", "bob -x"),
        ("accounts.remove", "-r"),
        ("accounts.remove", "bob  -r"),
        ("accounts.groups", "bob x y"),
        ("accounts.groups", ""),
        ("accounts.groups", " admin"),
        ("accounts.groups", "bob"),
        ("accounts.groups", "bob -x"),
        ("accounts.groups", "bob admin,,video"),
        ("accounts.groups", "bob admin,"),
        ("accounts.groups", "bob admin,admin"),
        ("accounts.groups", "bob Admin"),
        ("accounts.groups", "bob "),
    ] {
        assert_eq!(
            Wanted::from_request(action, target),
            Err(BAD_MESSAGE),
            "{action} {target:?}"
        );
    }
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
    let wanted = devctl();
    match p.decide(&test, NOW, Some(&session(2, 4)), &wanted, 0) {
        Decision::Ask(ask) => {
            assert_eq!(ask.ticket, [2; 16], "the session's screen, 2");
            assert_eq!(ask.program, "sudo");
            assert_eq!(ask.action, "run devctl as root");
            assert!(ask.rule.password);
        }
        other => panic!("{other:?}"),
    }
    match p.decide(&test, NOW, None, &wanted, 0) {
        Decision::Ask(ask) => {
            assert_eq!(ask.ticket, [0; 16], "the screen in front");
            assert_eq!(ask.program, "sudo");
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
        p.decide(&guest, NOW, Some(&session(3, 2)), &restart, 0),
        Decision::Refused
    );
    // Root is asked too, and refused when not in `admin` (N10: no uid is special).
    let root = Who {
        gid: 0,
        ..who(0, &[], 1)
    };
    assert_eq!(p.decide(&root, NOW, None, &restart, 0), Decision::Refused);
    // The primary group counts.
    let admin_primary = Who {
        gid: ADMIN,
        ..who(1002, &[], 1)
    };
    assert!(matches!(
        p.decide(&admin_primary, NOW, None, &restart, 0),
        Decision::Ask(_)
    ));
}

/// A grant remembered for a session covers that session only, and only for its time; the
/// test policy remembers nothing (ruling K24).
#[test]
fn administrative_approval_cannot_cross_a_desktop_lock() {
    let mut p = privilege(SHIPPED);
    let user = who(1000, &[ADMIN], 77);
    let wanted = Wanted::Restart("i8042".into());
    let desktop = session(sumi_proto::sessions::GRAPHICAL, 1);
    let Decision::Ask(ask) = p.decide(&user, NOW, Some(&desktop), &wanted, 0) else {
        panic!()
    };
    p.granted(&user, Some(&desktop), &wanted, &ask.rule, SECOND);
    assert!(matches!(
        p.decide(&user, NOW, Some(&desktop), &wanted, 2 * SECOND),
        Decision::Ask(_)
    ));
}

#[test]
fn remembered_per_session() {
    let mut p = privilege(SHIPPED);
    let test = who(1000, &[ADMIN], 77);
    let restart = Wanted::Restart("i8042".into());
    let Decision::Ask(ask) = p.decide(&test, NOW, Some(&session(2, 4)), &restart, 0) else {
        panic!("asks first");
    };
    p.granted(&test, Some(&session(2, 4)), &restart, &ask.rule, SECOND);
    assert!(matches!(
        p.decide(&test, NOW, Some(&session(2, 4)), &restart, 2 * SECOND),
        Decision::Remembered(_)
    ));
    // Another session is another app.
    let elsewhere = who(1000, &[ADMIN], 79);
    assert!(matches!(
        p.decide(&elsewhere, NOW, Some(&session(3, 5)), &restart, 2 * SECOND),
        Decision::Ask(_)
    ));
    assert!(matches!(
        p.decide(&test, NOW, Some(&session(2, 4)), &restart, 400 * SECOND),
        Decision::Ask(_)
    ));
    // Task 5 review M2: keyed by the requester's app and uid. A later session that has the
    // same number (a `logind` restarted) is another app; another user in the app is not
    // covered either.
    let later = who(1000, &[ADMIN], 78);
    assert!(matches!(
        p.decide(&later, NOW, Some(&session(2, 4)), &restart, 2 * SECOND),
        Decision::Ask(_)
    ));
    let other = who(1001, &[ADMIN], 77);
    assert!(matches!(
        p.decide(&other, NOW, Some(&session(2, 4)), &restart, 2 * SECOND),
        Decision::Ask(_)
    ));
    // Not in a session: never remembered.
    p.granted(&test, None, &restart, &ask.rule, SECOND);
    assert!(matches!(
        p.decide(&test, NOW, None, &restart, 2 * SECOND),
        Decision::Ask(_)
    ));

    let mut t = privilege(TESTCONF);
    let Decision::Ask(ask) = t.decide(&test, NOW, Some(&session(2, 4)), &restart, 0) else {
        panic!("asks first");
    };
    t.granted(&test, Some(&session(2, 4)), &restart, &ask.rule, SECOND);
    assert!(matches!(
        t.decide(&test, NOW, Some(&session(2, 4)), &restart, 2 * SECOND),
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

/// Phase 11 Task 8 (spec §5.4): `net.listen tcp:8080` / `udp:53` and `net.configure net0`,
/// their targets as the log names them, the box's words verbatim, the shipped and the login
/// boot's policy asking an administrator (with a password) and refusing anyone else, and the
/// grant asked of `netd` counted for the requester's app.
#[test]
fn net_actions_parse_and_word() {
    let cases = [
        (
            "net.listen",
            "tcp:8080",
            Wanted::NetListen {
                proto: Proto::Tcp,
                port: 8080,
            },
            "allow listening on tcp port 8080",
        ),
        (
            "net.listen",
            "udp:53",
            Wanted::NetListen {
                proto: Proto::Udp,
                port: 53,
            },
            "allow listening on udp port 53",
        ),
        (
            "net.listen",
            "tcp:65535",
            Wanted::NetListen {
                proto: Proto::Tcp,
                port: 65535,
            },
            "allow listening on tcp port 65535",
        ),
        (
            "net.configure",
            "net0",
            Wanted::NetConfigure {
                iface: "net0".into(),
            },
            "change the network settings of net0",
        ),
    ];
    for (action, target, wanted, words) in cases {
        assert_eq!(Wanted::from_request(action, target).as_ref(), Ok(&wanted));
        assert_eq!((wanted.action(), &*wanted.target()), (action, target));
        assert_eq!(wanted.words(), words);
        for text in [SHIPPED, TESTCONF] {
            let p = privilege(text);
            let admin = who(1000, &[ADMIN], 77);
            match p.decide(&admin, NOW, Some(&session(2, 4)), &wanted, 0) {
                Decision::Ask(ask) => {
                    assert_eq!(ask.action, words);
                    assert!(ask.rule.password);
                }
                other => panic!("{action} {target}: {other:?}"),
            }
            let guest = who(1001, &[], 5);
            assert_eq!(
                p.decide(&guest, NOW, Some(&session(2, 3)), &wanted, 0),
                Decision::Refused
            );
        }
        let g = net_grant(&who(1000, &[ADMIN], 4242), &wanted).unwrap();
        assert_eq!(g.app, 4242);
        let expected = match &wanted {
            Wanted::NetListen { proto, port } => sumi_proto::net::Action::Listen {
                proto: *proto,
                port: *port,
            },
            Wanted::NetConfigure { iface } => sumi_proto::net::Action::Configure {
                iface: iface.clone(),
            },
            _ => unreachable!(),
        };
        assert_eq!(g.action, expected);
    }
    // The shipped file remembers a net grant for 5 minutes, the login boot's never.
    let p = privilege(SHIPPED);
    let wanted = Wanted::NetListen {
        proto: Proto::Tcp,
        port: 8080,
    };
    let Decision::Ask(ask) = p.decide(&who(1000, &[ADMIN], 77), NOW, None, &wanted, 0) else {
        panic!()
    };
    assert_eq!(ask.rule.remember_ns, 300 * SECOND);
    let t = privilege(TESTCONF);
    let Decision::Ask(ask) = t.decide(&who(1000, &[ADMIN], 77), NOW, None, &wanted, 0) else {
        panic!()
    };
    assert_eq!(ask.rule.remember_ns, 0);
    assert_eq!(net_grant(&who(1000, &[ADMIN], 1), &devctl()), None);
}

/// Phase 11 Task 8: a `net.listen` target is `tcp:` or `udp:` and a decimal port 1 to 65535,
/// nothing else; a `net.configure` target is `netd`'s interface name: `net` and one or more
/// decimal digits, at most 15 bytes (so `eth0` is refused here, not after the box).
#[test]
fn bad_net_targets_are_refused() {
    for target in [
        "tcp:0",
        "tcp:70000",
        "tcp:65536",
        "sctp:1",
        "TCP:80",
        "tcp",
        "tcp:",
        ":80",
        "tcp:+80",
        "tcp:-1",
        "tcp: 80",
        "tcp:80 ",
        "tcp:8o",
        "tcp:000080",
        "tcp:022",
        "udp:053",
        "udp:1:2",
        "",
        "tcp:99999999999",
    ] {
        assert_eq!(
            Wanted::from_request("net.listen", target),
            Err(BAD_MESSAGE),
            "{target:?}"
        );
    }
    for target in [
        "",
        "net00000000000000",
        "abcdefghijklmnop",
        "0net",
        "Net0",
        "net 0",
        "net/0",
        "net0\n",
        "net-0",
        "net.0",
        "eth0",
        "net",
        "abcdefghijklmno",
        "net0a",
        "lo",
    ] {
        assert_eq!(
            Wanted::from_request("net.configure", target),
            Err(BAD_MESSAGE),
            "{target:?}"
        );
    }
    // 15 bytes is the most.
    assert!(Wanted::from_request("net.configure", "net012345678901").is_ok());
    assert!(Wanted::from_request("net.configure", "net0").is_ok());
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
        outcome_line(&devctl(), "test", &Outcome::Cancelled),
        "run-as-root devctl for test: cancelled"
    );
    assert_eq!(
        outcome_line(&devctl(), "test", &Outcome::Withdrawn),
        "run-as-root devctl for test: withdrawn (the requester left)"
    );
    assert_eq!(
        outcome_line(&restart, "test", &Outcome::Failed("devd: closed".into())),
        "devices.restart i8042 for test: failed (devd: closed)"
    );
}

/// `sudo`'s program (phase 7.7 Task 4): a bare name is `/bin`'s (the system image's programs);
/// a path must be below `/bin/`, `/sys/bin/` or `/boot/` with no `..`, `.` or empty part (task
/// 5 review M4: `privd`'s view holds its admin paths too, which it must never open as a
/// program for someone; phase 7.6 Task 1, ruling 76-D4: `/sys/` narrowed to `/sys/bin/`).
#[test]
fn program_path_takes_bin_sys_and_boot() {
    assert_eq!(program_path("ls").as_deref(), Some("/bin/ls"));
    assert_eq!(program_path("devctl").as_deref(), Some("/bin/devctl"));
    for kept in [
        "/bin/ls",
        "/sys/bin/ls",
        "/sys/bin/fude",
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
        "/usr/bin/cgreet2",
        "/usr/local/bin/cgreet2",
        "/bin/../x",
        "/bin/../admin/devices",
        "/sys/../admin/devices",
        "/sys/./bin/ls",
        "/bin//ls",
        "/bin/",
        "/sys/bin/",
        "/tmp/x",
        // Phase 7.6 Task 1 (ruling 76-D4): `/sys` holds programs only in `/sys/bin`; a
        // library or a data file of the image is no program.
        "/sys/lib/libc.so",
        "/sys/lib/ld-musl-x86_64.so.1",
        "/sys/etc/ld-musl-x86_64.path",
        "/sys/x",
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
        flags: 0,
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
        flags: 0,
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
    assert_eq!(p.decide(&test, NOW, None, &restart, 0), Decision::Refused);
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
    assert_eq!(p.decide(&test, NOW, None, &restart, 0), Decision::Refused);
    // Found: logged once, and the policy decides again.
    assert!(p.names_due(2 * NAMES_RETRY_NS).is_some());
    let admin = BTreeMap::from([("admin".to_string(), ADMIN)]);
    assert_eq!(p.names_found(&none, &admin), Some(Names::AllFound));
    assert!(matches!(
        p.decide(&test, NOW, None, &restart, 0),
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
    assert_eq!(pending.admit(7, 100, Header::default(), "first"), Ok(()));
    // The same session, on the same connection or another: refused.
    assert_eq!(
        pending.admit(7, 100, Header::default(), "again"),
        Err(("again", sumi_proto::BUSY))
    );
    assert_eq!(
        pending.admit(7, 101, Header::default(), "other"),
        Err(("other", sumi_proto::BUSY))
    );
    // Another session still gets a box.
    assert_eq!(pending.admit(8, 200, Header::default(), "theirs"), Ok(()));
    assert_eq!(pending.len(), 2);
    // The first requester goes away: its request is cancelled, its place kept.
    assert_eq!(pending.closed(100), vec!["first"]);
    assert_eq!(pending.closed(100), Vec::<&str>::new());
    assert_eq!(
        pending.admit(7, 102, Header::default(), "later"),
        Err(("later", sumi_proto::BUSY))
    );
    // Its worker is done: the session may ask again.
    assert_eq!(pending.done(7), None);
    assert_eq!(pending.admit(7, 102, Header::default(), "later"), Ok(()));
    // A request done before its connection closed gives its token back for the caller.
    assert_eq!(pending.done(8), Some("theirs"));
    assert_eq!(pending.closed(200), Vec::<&str>::new());
}

/// Shutdown spec §6.5: on `STOP` `privd` answers every request it holds `UNAVAILABLE` (each on
/// its own connection, with its own `txid`), and its workers' tokens come back to cancel them
/// (that takes any admin box down). A request whose requester already left has nobody to
/// answer. Nothing is held afterwards.
#[test]
fn pending_answered_unavailable_on_stop() {
    let at = |txid| Header {
        txid,
        ordinal: sumi_proto::privilege::REQUEST,
        ..Header::default()
    };
    let mut pending: Pending<&str> = Pending::default();
    assert_eq!(pending.admit(7, 100, at(41), "first"), Ok(()));
    assert_eq!(pending.admit(8, 200, at(42), "second"), Ok(()));
    assert_eq!(pending.admit(9, 300, at(43), "gone"), Ok(()));
    // Its requester left before the stop.
    assert_eq!(pending.closed(300), vec!["gone"]);
    let mut stopped = pending.stop();
    stopped.sort_by_key(|s| s.conn);
    assert_eq!(stopped.len(), 2);
    for s in &stopped {
        assert_eq!(s.status, sumi_proto::UNAVAILABLE);
    }
    assert_eq!((stopped[0].conn, stopped[0].header.txid), (100, 41));
    assert_eq!(stopped[0].header.ordinal, sumi_proto::privilege::REQUEST);
    assert_eq!(stopped[0].token, "first");
    assert_eq!((stopped[1].conn, stopped[1].header.txid), (200, 42));
    assert_eq!(stopped[1].token, "second");
    assert!(pending.is_empty());
    // Nothing is held, so a second stop answers nobody.
    assert!(pending.stop().is_empty());
    // And the places are free again (the loop is about to exit anyway).
    assert_eq!(pending.admit(7, 101, at(1), "x"), Ok(()));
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
    let mut g = AccountGrant::new(Wanted::SetPassword("guest".into()));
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
            flags: 0,
        };
        let mut bytes = vec![0u8; startup.encoded_len()];
        let n = startup.encode(&mut bytes).unwrap();
        assert_eq!(startup_parts(&bytes[..n]).unwrap().terminal, marks);
    }
}

/// `pairs` as owned text.
fn env_of(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Phase 7.7 Task 8 (invariant A8, the first lock): every variable whose name starts with
/// `LD_`, in exactly that case, is taken out of a root program's environment, whatever its
/// value and however often it is given; every other variable stays, in its order, whatever
/// its value says.
#[test]
fn strips_every_ld_variable() {
    let given = env_of(&[
        ("PATH", "/bin"),
        ("LD_PRELOAD", "/sys/lib/libshout.so"),
        ("ld_preload", "/sys/lib/libshout.so"),
        ("LD_LIBRARY_PATH", "/sys/lib/second"),
        ("XLD_PRELOAD", "x"),
        ("LD_AUDIT", "/sys/lib/libshout.so"),
        ("LD_", "x"),
        // An empty value goes too: the name alone decides.
        ("LD_PRELOAD", ""),
        // A name given twice goes twice (pre-flight A12 d).
        ("LD_PRELOAD", "/sys/lib/second/libgreet.so"),
        // A value is never read: one that looks like a variable stays with its name.
        ("NOTE", "LD_PRELOAD=/sys/lib/libshout.so"),
        ("Ld_PRELOAD", "x"),
        ("LD", "x"),
        ("_LD_PRELOAD", "x"),
        ("LD_DEBUG", "all"),
        ("HOME", "/home/test"),
    ]);
    let kept = env_of(&[
        ("PATH", "/bin"),
        ("ld_preload", "/sys/lib/libshout.so"),
        ("XLD_PRELOAD", "x"),
        ("NOTE", "LD_PRELOAD=/sys/lib/libshout.so"),
        ("Ld_PRELOAD", "x"),
        ("LD", "x"),
        ("_LD_PRELOAD", "x"),
        ("HOME", "/home/test"),
    ]);
    assert_eq!(strip_ld(given), kept);
    // Nothing to strip, and nothing at all.
    assert_eq!(strip_ld(kept.clone()), kept);
    assert_eq!(strip_ld(Vec::new()), Vec::new());
    // Only `LD_` variables: nothing is left.
    let only = env_of(&[("LD_PRELOAD", "a"), ("LD_LIBRARY_PATH", "b")]);
    assert_eq!(strip_ld(only), Vec::new());
}

/// A start-up message as `sudo` sends it, with `env` and `flags`.
fn run_startup(env: &[(&[u8], &[u8])], flags: u8) -> Vec<u8> {
    let startup = sumi_proto::startup::Startup {
        args: vec![b"cgreet", b"x"],
        env: env.to_vec(),
        cwd: b"/tmp",
        terminal: 0b111,
        flags,
    };
    let mut bytes = vec![0u8; startup.encoded_len()];
    let n = startup.encode(&mut bytes).unwrap();
    bytes.truncate(n);
    bytes
}

/// Phase 7.7 Task 8 (invariant A8): what `run_as_root` builds the child's start from
/// ([`startup_parts`]) has the asker's environment without its `LD_*` variables, so the strip
/// cannot be left out on the way to the spawn.
#[test]
fn root_environment_has_no_ld_variables() {
    let bytes = run_startup(
        &[
            (b"LD_PRELOAD", b"/sys/lib/libshout.so"),
            (b"PATH", b"/bin"),
            (b"LD_LIBRARY_PATH", b"/sys/lib/second"),
            (b"TERM", b"sumi"),
            (b"LD_PRELOAD", b""),
        ],
        0,
    );
    let parts = startup_parts(&bytes).unwrap();
    assert_eq!(parts.env, env_of(&[("PATH", "/bin"), ("TERM", "sumi")]));
    // The rest is the asker's, as before.
    assert_eq!(parts.args, ["x"]);
    assert_eq!(parts.cwd, "/tmp");
    assert_eq!(parts.terminal, 0b111);
}

/// Phase 7.7 Task 8 (pre-flight A12 b): the mark is `privd`'s to set, never the asker's to
/// give or to withhold. `privd` builds the child's message itself from [`StartupParts`],
/// which has no flags: the asker's message with the mark and without it read the same
/// (`run_as_root` marks every start; the fude-libs boot's `s10.out` shows it).
#[test]
fn askers_flags_are_not_passed_on() {
    let env: &[(&[u8], &[u8])] = &[(b"PATH", b"/bin")];
    let unmarked = startup_parts(&run_startup(env, 0)).unwrap();
    let marked = startup_parts(&run_startup(env, sumi_proto::startup::FLAG_SECURE)).unwrap();
    assert_eq!(unmarked, marked);
    // The parts hold exactly these four things (a new field must be thought about here).
    let StartupParts {
        args: _,
        env: _,
        cwd: _,
        terminal: _,
    } = marked;
    // A flag that means nothing is a message that does not read: refused before any box.
    let mut bad = run_startup(env, 0);
    *bad.last_mut().unwrap() = 0b10;
    assert_eq!(startup_parts(&bad), None);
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
    // Phase 7.6 Task 1 (ruling 76-D4): `/sys/bin/fude` is `/bin/fude` (N11), so a shell too.
    assert!(gives_job("/sys/bin/fude"));
    for other in [
        "/sys/bin/fude2",
        "/sys/bin/",
        "/sys/fude",
        "/sys/bin/x/fude",
    ] {
        assert!(!gives_job(other), "{other}");
    }
}

/// Phase 7.6 Task 1 (spec §5.1 item 5; rulings 76-C5, 76-C8 I1): a root program's environment
/// is built afresh, as Linux's `sudo` does with `env_reset`. Kept from the asker: `TERM`,
/// `LANG`, every `LC_*`, and `TZ` only without a `/`; set: `PATH=/bin:/usr/local/bin:/usr/bin`, root's `HOME`,
/// `USER`, `LOGNAME` and `SHELL`, and the asker's `SUDO_USER`, `SUDO_UID`, `SUDO_GID`;
/// nothing else (so no `PATH` and no `HOME` of the asker's choosing, the roads to code the box
/// never named).
#[test]
fn root_environment_is_reset() {
    let asker = env_of(&[
        ("PATH", "/tmp/x:/bin"),
        ("HOME", "/tmp/h"),
        ("TERM", "xterm-256color"),
        ("LANG", "C.UTF-8"),
        ("LC_ALL", "C"),
        ("TZ", "CET-1"),
        ("COLORTERM", "truecolor"),
        ("EDITOR", "kibi"),
        ("LD_PRELOAD", "/tmp/l.so"),
        ("FOO", "1"),
    ]);
    let root = RootAccount::new("/home/root", "/bin/fude")
        .with_zone(&sumi_tz::Rule::parse("CET-1CEST,M3.5.0,M10.5.0/3").unwrap());
    let sorted = |mut env: Vec<(String, String)>| {
        env.sort();
        env
    };
    let want = sorted(env_of(&[
        ("TERM", "xterm-256color"),
        ("LANG", "C.UTF-8"),
        ("LC_ALL", "C"),
        ("TZ", "CET-1"),
        ("PATH", "/bin:/usr/local/bin:/usr/bin"),
        ("HOME", "/home/root"),
        ("USER", "root"),
        ("LOGNAME", "root"),
        ("SHELL", "/bin/fude"),
        ("SUDO_USER", "shelltest"),
        ("SUDO_UID", "1002"),
        ("SUDO_GID", "1002"),
    ]));
    let ids = (1002, 1002, "shelltest");
    assert_eq!(sorted(root_environment(&asker, &root, ids)), want);
    // A `TZ` is kept exactly when `sumi_tz::Rule::parse` accepts it (phase 7.6 Task 3, ruling
    // 76-T1-tz): a rule can never name a file, which musl would read in an unmarked child
    // (a value that starts, after an optional `:`, with `/` or `.` is a file of the asker's
    // working directory to it). Everything else goes: a path, a zone name of a database Sumi
    // has none of, junk.
    for tz in [
        "/etc/localtime",
        ":Europe/x",
        ".z",
        ":.z",
        "./z",
        "..",
        "z.z",
        "/x",
        ":/x",
        "junk",
        "Europe/Amsterdam",
        ":UTC",
        "CET",
        "",
        "CET-1CEST,M13.1.0",
    ] {
        let mut asker = asker.clone();
        asker.retain(|(k, _)| k != "TZ");
        asker.push(("TZ".into(), tz.into()));
        let env = root_environment(&asker, &root, ids);
        // Not the asker's: the system's rule in its place (review m3), so a C child's
        // `localtime` and the tools agree.
        let tzs: Vec<&str> = env
            .iter()
            .filter(|(k, _)| k == "TZ")
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(tzs, ["CET-1CEST,M3.5.0,M10.5.0/3"], "{tz}: {env:?}");
    }
    // No `TZ` at all: the system's as well.
    let mut none = asker.clone();
    none.retain(|(k, _)| k != "TZ");
    let env = root_environment(&none, &root, ids);
    assert!(
        env.contains(&("TZ".into(), "CET-1CEST,M3.5.0,M10.5.0/3".into())),
        "{env:?}"
    );
    // A root account with no zone given says `UTC0`.
    assert_eq!(RootAccount::new("/", "/bin/fude").zone, "UTC0");
    // The rules stay, with the dots of their `M3.5.0` dates and the slashes of their times.
    for tz in [
        "CET-1",
        "UTC",
        "<+03>-3",
        "EST5EDT",
        "CET-1CEST,M3.5.0,M10.5.0/3",
        "AEST-10AEDT,M10.1.0,M4.1.0/3",
        "<-03>3<-02>,M3.5.0/-2,M10.5.0/-1",
    ] {
        let mut asker = asker.clone();
        asker.retain(|(k, _)| k != "TZ");
        asker.push(("TZ".into(), tz.into()));
        let env = root_environment(&asker, &root, ids);
        assert!(env.contains(&("TZ".into(), tz.into())), "{tz}: {env:?}");
    }
    // Fude's own roads to an init file of the asker's choosing go with the rest (pre-flight
    // A9), and every `LC_*` stays.
    let more = env_of(&[
        ("FUDE_INIT", "/tmp/h/init"),
        ("XDG_CONFIG_HOME", "/tmp/h"),
        ("LC_TIME", "C"),
        ("LCX", "1"),
    ]);
    let env = root_environment(&more, &root, ids);
    let names: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
    assert!(names.contains(&"LC_TIME"), "{names:?}");
    for gone in ["FUDE_INIT", "XDG_CONFIG_HOME", "LCX"] {
        assert!(!names.contains(&gone), "{gone}: {names:?}");
    }
    // Root without a home: `HOME=/`.
    let homeless = RootAccount::new("", "/bin/fude");
    let env = root_environment(&[], &homeless, ids);
    assert!(env.contains(&("HOME".into(), "/".into())), "{env:?}");
}

#[test]
fn unknown_image_never_borrows_a_name_from_the_request() {
    let p = privilege(SHIPPED);
    let mut sender = who(1000, &[ADMIN], 77);
    for tag in [0, u64::MAX] {
        sender.image_tag = tag;
        let Decision::Ask(ask) = p.decide(&sender, NOW, Some(&session(2, 4)), &devctl(), 0) else {
            panic!()
        };
        assert_eq!(ask.program, "Unknown executable");
    }
    // ps -a also prompts through processes.list, even though its call lives in platform.rs.
    assert!(sumi_abi::SYSTEM_IMAGES.contains(&"ps"));
    for name in sumi_abi::SYSTEM_IMAGES {
        assert!(name.len() <= LONGEST_PROGRAM.len());
    }
}

/// The longest program label.
const LONGEST_PROGRAM: &str = "Unknown executable";

/// The box's line for `command` with the longest program: whether `dispd`'s three rows show
/// it whole (`sumi_style::admin_box::fits`) and it ends with ` as root`.
fn shown_whole(command: &str) -> bool {
    let line = box_line(LONGEST_PROGRAM, &format!("run {command} as root"));
    sumi_style::admin_box::fits(&line) && line.ends_with(" as root")
}

/// Phase 7.6 Task 1 (spec §5.1; ruling 76-C8 I2; pre-flight A8), final fix wave (review I-B,
/// rulings 76-T2b-cmd and 76-final-B): the box shows the command line, not only the program,
/// over the box's three rows (ruling 76-T2b-wrap): at most [`BOX_COMMAND_MAX`] characters,
/// fewer if that many would not fit the rows whole with the longest program the box can name,
/// `…` last when cut; so `as root` is always shown. Every run of whitespace is one space.
#[test]
fn box_shows_the_command_line() {
    assert_eq!(
        box_command("env", &["/tmp/evil".to_string()]),
        "env /tmp/evil"
    );
    assert_eq!(box_command("ls", &[]), "ls");
    // What three rows of 56 hold, less `Unknown executable wants to run ` and ` as root`.
    assert_eq!(BOX_COMMAND_MAX, 3 * 56 - 32 - 8);
    // A real `sudo fude -c …` of 120 characters is shown whole (it was cut at 24).
    let script = "cd /tmp && tar -c -f /tmp/backup-2026-12-12.tar /home/jeff /boot/etc && ls -l \
                  /tmp/backup-2026-12-12.tar | wc -c";
    let args = ["-c".to_string(), script.to_string()];
    let whole = format!("fude -c {script}");
    assert_eq!(whole.chars().count(), 120);
    assert_eq!(box_command("fude", &args), whole);
    let w = Wanted::run_as_root("fude", &args).unwrap();
    assert_eq!(w.words(), format!("run {whole} as root"));
    assert!(shown_whole(&box_command("fude", &args)));
    // Longer: cut with `…`, and still whole in the rows, `as root` last.
    let long = "a".repeat(300);
    let cut = box_command("env", std::slice::from_ref(&long));
    assert!(cut.ends_with('…') && cut.starts_with("env aaa"), "{cut}");
    assert!(cut.chars().count() <= BOX_COMMAND_MAX, "{cut}");
    assert!(shown_whole(&cut), "{cut}");
    // Every shape of command line, words of every length: never past the rows, never cut
    // when it fits, never shorter than it must be.
    for word in 1..=60 {
        for len in (1..=200).step_by(7) {
            let text: String = (0..len)
                .map(|i| if i % (word + 1) == word { ' ' } else { 'w' })
                .collect();
            let shown = box_command("x", std::slice::from_ref(&text));
            assert!(shown_whole(&shown), "{word} {len}: {shown}");
            assert!(
                shown.chars().count() <= BOX_COMMAND_MAX,
                "{word} {len}: {shown}"
            );
            let full = box_command("x", &[])
                + " "
                + &text.split_whitespace().collect::<Vec<_>>().join(" ");
            if shown_whole(&full) && full.chars().count() <= BOX_COMMAND_MAX {
                assert_eq!(shown, full, "{word} {len}");
            }
        }
    }
    // Exactly the limit is not cut, when the rows hold it.
    let exact = format!("env {}", "b ".repeat((BOX_COMMAND_MAX - 4) / 2).trim_end());
    let args: Vec<String> = exact.split(' ').skip(1).map(String::from).collect();
    if shown_whole(&exact) {
        assert_eq!(box_command("env", &args), exact);
    }
    // Fix round 1 (review I2): every run of whitespace is one space, so padding cannot push
    // the rest of the command out of the box; and a cut line ends with `…`, visibly.
    let padded = format!("id{}; /tmp/evil", " ".repeat(20));
    assert_eq!(
        box_command("fude", &["-c".to_string(), padded]),
        "fude -c id ; /tmp/evil"
    );
    assert_eq!(
        box_command(
            "fude",
            &["  -c ".to_string(), "\u{a0}\u{3000}id  ".to_string()]
        ),
        "fude -c id"
    );
    assert_eq!(box_command("ls", &[String::new(), "x".into()]), "ls x");
}

/// Final fix wave (review I-B and Task 1's rm1/m3, ruling 76-final-B): a control character
/// (C0, DEL, C1: a tab and a line break included) or a Unicode format character (category Cf:
/// the zero-width ones, the bidi embeddings, overrides and isolates, the byte-order mark, the
/// invisible operators, the tags, …) in the command line is shown as a visible mark
/// ([`BOX_MARK`], U+FFFD), never passed to the box: a right-to-left override or a zero-width
/// space could make the box show another command than the one that runs.
#[test]
fn box_marks_controls_and_format_characters() {
    assert_eq!(BOX_MARK, '\u{fffd}');
    let m = BOX_MARK;
    for bad in [
        '\u{0}',
        '\t',
        '\n',
        '\r',
        '\x1b',
        '\u{7f}',
        '\u{85}',
        '\u{9b}',
        '\u{ad}',
        '\u{600}',
        '\u{61c}',
        '\u{6dd}',
        '\u{70f}',
        '\u{890}',
        '\u{8e2}',
        '\u{180e}',
        '\u{200b}',
        '\u{200c}',
        '\u{200d}',
        '\u{200e}',
        '\u{200f}',
        '\u{202a}',
        '\u{202b}',
        '\u{202c}',
        '\u{202d}',
        '\u{202e}',
        '\u{2060}',
        '\u{2061}',
        '\u{2064}',
        '\u{2066}',
        '\u{2067}',
        '\u{2068}',
        '\u{2069}',
        '\u{206a}',
        '\u{206f}',
        '\u{feff}',
        '\u{fff9}',
        '\u{fffb}',
        '\u{110bd}',
        '\u{110cd}',
        '\u{13430}',
        '\u{1343f}',
        '\u{1bca0}',
        '\u{1bca3}',
        '\u{1d173}',
        '\u{1d17a}',
        '\u{e0001}',
        '\u{e0020}',
        '\u{e007f}',
    ] {
        assert!(box_hides(bad), "{bad:?}");
        assert_eq!(
            box_command("cat", &[format!("a{bad}b")]),
            format!("cat a{m}b"),
            "{bad:?}"
        );
    }
    // What the box may show as it is: letters, signs, spaces (collapsed), marks of its own.
    for fine in [
        'a', 'é', '€', ' ', '…', '\u{a0}', '\u{2028}', '\u{300}', '\u{fe0f}', '\u{fffd}',
    ] {
        assert!(!box_hides(fine), "{fine:?}");
    }
    // The spoof the review named: `cat` of an override-reversed name is shown marked.
    assert_eq!(
        box_command("cat", &["/tmp/\u{202e}txt.exe".to_string()]),
        format!("cat /tmp/{m}txt.exe")
    );
    assert_eq!(
        box_command(
            "fude",
            &["-c".to_string(), "id\u{200b};rm -r ~".to_string()]
        ),
        format!("fude -c id{m};rm -r ~")
    );
    // Marks are not whitespace: a tab run is as many marks, never collapsed out of sight.
    assert_eq!(
        box_command("echo", &["a\t\tb".to_string()]),
        format!("echo a{m}{m}b")
    );
}

/// Phase 7.6 Task 1 (spec §5.1; ruling 76-C8 I9), final fix wave (review I-A, ruling
/// 76-final-A): each root program's view counts for `privd`'s app at `nsd` (64 at most) for as
/// long as the view lives, which is until its last connection closes: a root Fude's background
/// child holds it after the Fude has ended. So the cap counts live views, not processes: one
/// requesting app may hold at most [`ROOT_PROGRAMS_PER_APP`] at once, its starts counting from
/// their admission; another app is not held up by it; a place frees only when its view has
/// ended ([`RootViews::forget_ended`]: `privd` asks the view's quota), or when no view was made.
#[test]
fn ninth_root_view_is_busy() {
    use std::collections::BTreeSet;
    assert_eq!(ROOT_PROGRAMS_PER_APP, 8);
    let mut live = RootViews::<u32>::default();
    // Views 0 to 7 of app 7: seven made, the eighth still starting.
    for view in 0..8 {
        assert_eq!(live.admit(7), Ok(()));
        if view < 7 {
            live.made(7, view);
        }
    }
    assert!(live.full(7));
    assert_eq!(live.admit(7), Err(sumi_proto::BUSY));
    // Another app is not held up.
    assert!(!live.full(8));
    assert_eq!(live.admit(8), Ok(()));
    live.made(8, 100);
    // The eighth start made no view: its place is free again.
    live.unmade(7);
    assert!(!live.full(7));
    assert_eq!(live.admit(7), Ok(()));
    live.made(7, 7);
    assert_eq!(live.admit(7), Err(sumi_proto::BUSY));
    // The programs ended, but their views live on (a background child holds them): nothing
    // is freed until a view itself has ended.
    let ended: BTreeSet<u32> = BTreeSet::new();
    assert!(live.forget_ended(|v| ended.contains(v)).is_empty());
    assert_eq!(live.admit(7), Err(sumi_proto::BUSY));
    // Two of app 7's views end, and app 8's: forgotten, given back to be closed, and two
    // places of app 7 free.
    let ended: BTreeSet<u32> = [2, 5, 100].into();
    let mut gone = live.forget_ended(|v| ended.contains(v));
    gone.sort_unstable();
    assert_eq!(gone, [2, 5, 100]);
    assert_eq!(live.held(7), 6);
    assert_eq!(live.held(8), 0);
    assert_eq!(live.admit(7), Ok(()));
    assert_eq!(live.admit(7), Ok(()));
    assert_eq!(live.admit(7), Err(sumi_proto::BUSY));
    // An app with nothing held is no entry at all (an app that ran `sudo` once and logged out
    // leaves nothing behind once its views end).
    assert!(live.forget_ended(|_| true).len() == 6);
    live.unmade(7);
    live.unmade(7);
    assert_eq!(live.apps(), 0);
    // A place given back that was never taken changes nothing.
    live.unmade(9);
    assert_eq!(live.apps(), 0);
}

/// Phase 7.6 Task 1 (spec §5.2; ruling 76-C8 I10): the policy's group test needs the group in
/// the stamp *and* in `accountd`'s current `GROUPS_OF` of the stamp's uid, so a user taken out
/// of `admin` is refused while his session's stamp still says `admin`; no answer passes no
/// group test (fails closed).
#[test]
fn group_test_reads_current_groups() {
    let p = privilege(TESTCONF);
    let jeff = who(1002, &[ADMIN], 7);
    let restart = Wanted::Restart("i8042".into());
    let current = |c: Option<&[u32]>| p.decide(&jeff, c, Some(&session(2, 4)), &restart, 0);
    assert_eq!(current(Some(&[1002])), Decision::Refused);
    assert!(matches!(current(Some(&[1002, ADMIN])), Decision::Ask(_)));
    assert_eq!(current(None), Decision::Refused);
    // A group in the current list but not in the stamp counts for nothing either.
    let outsider = who(1003, &[], 8);
    assert_eq!(
        p.decide(&outsider, Some(&[1003, ADMIN]), None, &restart, 0),
        Decision::Refused
    );
}

/// `msg` encoded, with `txid`.
fn message(
    txid: u32,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, sumi_proto::Status>,
) -> Vec<u8> {
    let mut buf = vec![0u8; 4096];
    let n = encode(&mut buf).unwrap();
    buf.truncate(n);
    sumi_proto::header::set_txid(&mut buf, txid).unwrap();
    buf
}

/// An `ADD_USER` of `name` with the fields given.
fn add_user(name: &str, uid: u32, gid: u32, home: &str, shell: &str) -> Vec<u8> {
    add_user_called(name, "Bob Dobbs", uid, gid, home, shell)
}

/// An `ADD_USER` of `name` with the full name `full_name`.
fn add_user_called(
    name: &str,
    full_name: &str,
    uid: u32,
    gid: u32,
    home: &str,
    shell: &str,
) -> Vec<u8> {
    use sumi_proto::accounts::{AddUser, User};
    let user = User {
        name,
        uid,
        gid,
        full_name,
        home,
        shell,
    };
    message(1, |b| AddUser { user }.encode(b))
}

fn remove_user(name: &str) -> Vec<u8> {
    message(1, |b| sumi_proto::accounts::RemoveUser { name }.encode(b))
}

fn set_groups(name: &str, groups: &[&str]) -> Vec<u8> {
    let groups = groups.to_vec();
    message(1, |b| {
        sumi_proto::accounts::SetGroups { name, groups }.encode(b)
    })
}

/// Every request kind but the one a grant passes, for `name`: each `AccessDenied`.
fn others(name: &str) -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("set password", set_password(name, 1)),
        (
            "add",
            add_user(name, 0, 0, &format!("/home/{name}"), "/bin/fude"),
        ),
        ("remove", remove_user(name)),
        ("groups", set_groups(name, &["admin"])),
    ]
}

/// A grant's life once its one request passes: on its way a second is `BUSY`; refused, it is
/// usable again; done, it is spent.
fn grant_life(g: &mut AccountGrant, good: &[u8]) {
    let denied = sumi_proto::from_error(sumi_abi::Error::AccessDenied);
    assert_eq!(g.request(good), Ok(()));
    assert!(g.sending());
    assert_eq!(g.request(good), Err(sumi_proto::BUSY));
    g.answered(sumi_proto::EXISTS);
    assert!(!g.sending() && !g.spent());
    assert_eq!(g.request(good), Ok(()));
    g.answered(sumi_proto::OK);
    assert!(g.spent());
    assert_eq!(g.request(good), Err(denied));
}

/// Phase 7.6 (spec §5.2, ruling 76-C8 K1): the grant for `accounts.add bob` passes one
/// `ADD_USER` of bob in the fixed shape (uid and gid 0, `/home/bob`, `/bin/fude`), nothing
/// else; `privd` then builds its own from the name and the full name.
#[test]
fn add_grant_is_one_add_user() {
    let denied = sumi_proto::from_error(sumi_abi::Error::AccessDenied);
    let mut g = AccountGrant::new(Wanted::AddUser("bob".into()));
    for (what, msg) in others("bob") {
        if what != "add" {
            assert_eq!(g.request(&msg), Err(denied), "{what}");
        }
    }
    assert_eq!(
        g.request(&add_user("carol", 0, 0, "/home/carol", "/bin/fude")),
        Err(denied),
        "another user"
    );
    assert_eq!(g.request(b"\x00"), Err(BAD_MESSAGE));
    let good = add_user("bob", 0, 0, "/home/bob", "/bin/fude");
    // `privd`'s own: the name and the full name, nothing else of the tool's.
    let built = add_user_request("bob", &good).unwrap();
    let back = sumi_proto::accounts::AddUser::decode(&built).unwrap().user;
    assert_eq!(
        (
            back.name,
            back.uid,
            back.gid,
            back.full_name,
            back.home,
            back.shell
        ),
        ("bob", 0, 0, "Bob Dobbs", "/home/bob", "/bin/fude")
    );
    assert_eq!(sumi_proto::header::Header::decode(&built).unwrap().txid, 0);
    assert_eq!(add_user_request("bob", &remove_user("bob")), None);
    grant_life(&mut g, &good);
}

/// Ruling 76-C8 K1: an `ADD_USER` that chooses a field the box did not name (admin's gid 10,
/// a uid, a shell, another user's home) is refused, and the grant stays usable.
#[test]
fn add_grant_refuses_chosen_fields() {
    let denied = sumi_proto::from_error(sumi_abi::Error::AccessDenied);
    let mut g = AccountGrant::new(Wanted::AddUser("bob".into()));
    for (what, msg) in [
        ("gid 10", add_user("bob", 0, 10, "/home/bob", "/bin/fude")),
        (
            "uid 1003",
            add_user("bob", 1003, 0, "/home/bob", "/bin/fude"),
        ),
        ("shell", add_user("bob", 0, 0, "/home/bob", "/tmp/x")),
        ("home", add_user("bob", 0, 0, "/home/root", "/bin/fude")),
        (
            "home with a slash",
            add_user("bob", 0, 0, "/home/bob/", "/bin/fude"),
        ),
        // Fix round 1, review I2: a full name that would write other fields, or other users,
        // into the record (`:`, a line break, any control character; one past its bound
        // cannot be sent: the wire refuses it).
        (
            "full name with a line",
            add_user_called(
                "bob",
                "x:/h:/bin/sh\nevil:1:0:y",
                0,
                0,
                "/home/bob",
                "/bin/fude",
            ),
        ),
        (
            "full name with a colon",
            add_user_called("bob", "Bob: admin", 0, 0, "/home/bob", "/bin/fude"),
        ),
        (
            "full name with an escape",
            add_user_called("bob", "Bob\x1b[2J", 0, 0, "/home/bob", "/bin/fude"),
        ),
    ] {
        assert_eq!(g.request(&msg), Err(denied), "{what}");
        assert!(!g.sending() && !g.spent(), "{what}");
    }
    assert_eq!(
        g.request(&add_user("bob", 0, 0, "/home/bob", "/bin/fude")),
        Ok(())
    );
}

/// Phase 7.6: the grant for `accounts.remove bob` (with `-r` or not) passes one
/// `REMOVE_USER` of bob, nothing else; whether the files go is the grant's.
#[test]
fn remove_grant_is_one_remove_user() {
    let denied = sumi_proto::from_error(sumi_abi::Error::AccessDenied);
    for files in [false, true] {
        let mut g = AccountGrant::new(Wanted::RemoveUser {
            name: "bob".into(),
            files,
        });
        for (what, msg) in others("bob") {
            if what != "remove" {
                assert_eq!(g.request(&msg), Err(denied), "{what}");
            }
        }
        assert_eq!(g.request(&remove_user("root")), Err(denied));
        assert_eq!(g.request(&remove_user("carol")), Err(denied));
        grant_life(&mut g, &remove_user("bob"));
    }
}

/// Phase 7.6: the grant for `accounts.groups bob admin` passes one `SET_GROUPS` of bob with
/// that list, nothing else.
#[test]
fn groups_grant_is_one_set_groups() {
    let denied = sumi_proto::from_error(sumi_abi::Error::AccessDenied);
    let mut g = AccountGrant::new(Wanted::from_request("accounts.groups", "bob admin").unwrap());
    for (what, msg) in others("bob") {
        if what != "groups" {
            assert_eq!(g.request(&msg), Err(denied), "{what}");
        }
    }
    assert_eq!(g.request(&set_groups("carol", &["admin"])), Err(denied));
    grant_life(&mut g, &set_groups("bob", &["admin"]));
}

/// Ruling 76-C8 I3, Review Focus 3: a groups grant passes exactly the list its box named:
/// `bob admin,video` passes `admin,video`, never `admin,video,wheel`, a part of it, or
/// another order; `bob -` passes only the empty list.
#[test]
fn groups_grant_passes_only_its_list() {
    let denied = sumi_proto::from_error(sumi_abi::Error::AccessDenied);
    let mut g =
        AccountGrant::new(Wanted::from_request("accounts.groups", "bob admin,video").unwrap());
    for list in [
        &["admin", "video", "wheel"][..],
        &["admin"],
        &["video", "admin"],
        &[],
        &["wheel"],
    ] {
        assert_eq!(g.request(&set_groups("bob", list)), Err(denied), "{list:?}");
    }
    assert_eq!(g.request(&set_groups("bob", &["admin", "video"])), Ok(()));
    let mut none = AccountGrant::new(Wanted::from_request("accounts.groups", "bob -").unwrap());
    assert_eq!(none.kind().words(), "set the groups of bob to none");
    for list in [&["admin"][..], &["-"], &[""]] {
        let msg = message(1, |b| {
            sumi_proto::accounts::SetGroups {
                name: "bob",
                groups: list.to_vec(),
            }
            .encode(b)
        });
        assert_eq!(none.request(&msg), Err(denied), "{list:?}");
    }
    assert_eq!(none.request(&set_groups("bob", &[])), Ok(()));
}

/// Ruling 76-D9, pre-flight A6: one account change at a time, from its request through its
/// grant; a second is `BUSY` at its request (before any box). A refused request frees it; a
/// grant holds it until spent or closed.
#[test]
fn account_changes_are_one_at_a_time() {
    let mut c = AccountChanges::default();
    assert!(!c.busy());
    assert_eq!(c.begin(7), Ok(()));
    assert_eq!(c.begin(8), Err(sumi_proto::BUSY));
    assert_eq!(c.begin(7), Err(sumi_proto::BUSY), "the same app too");
    // Another app's end frees nothing.
    c.not_granted(8);
    c.grant_ended(7);
    assert!(c.busy());
    // Refused (policy, password, Esc): free.
    c.not_granted(7);
    assert!(!c.busy());
    assert_eq!(c.begin(8), Ok(()));
    // Granted: the grant's connection holds it.
    c.granted(8, 500);
    c.not_granted(8);
    assert_eq!(c.begin(9), Err(sumi_proto::BUSY), "held by the grant");
    c.grant_ended(501);
    assert_eq!(c.begin(9), Err(sumi_proto::BUSY));
    c.grant_ended(500);
    assert_eq!(c.begin(9), Ok(()));
    // A grant for an app that no longer asks takes nothing.
    c.not_granted(9);
    c.granted(9, 600);
    assert!(!c.busy());
}

/// Fix round 1, review I1, and ruling 76-T2b-wrap: `dispd` shows `<program> wants to
/// <action>` over at most three rows of 56 characters ([`sumi_style::admin_box`]); an account
/// request whose line would still be cut is refused before any box ([`Decision::TooLong`]).
/// With the longest program `privd` can name (`Unknown executable`), sixteen groups whose
/// third row is exactly 56 characters are asked; one character more is not.
#[test]
fn account_box_line_fits_or_is_refused() {
    use sumi_style::admin_box::{TEXT_MAX, wrap};
    let p = privilege(SHIPPED);
    let admin = Who {
        image_tag: 0,
        ..who(1000, &[ADMIN], 7)
    };
    let longest = session(2, u32::MAX);
    let groups = |target: &str| Wanted::from_request("accounts.groups", target).unwrap();
    let list = |last: &str| {
        let mut names: Vec<String> = (1..16).map(|i| format!("grp{i:02}")).collect();
        names.push(last.to_string());
        format!("bob {}", names.join(","))
    };
    let fits = groups(&list("grp16xx"));
    match p.decide(&admin, NOW, Some(&longest), &fits, 0) {
        Decision::Ask(ask) => {
            let line = box_line(&ask.program, &ask.action);
            let w = wrap(&line);
            assert!(!w.cut, "{line}");
            assert_eq!(w.len, 3);
            let third = w.rows[2];
            assert_eq!(line[third.start..third.end].chars().count(), TEXT_MAX);
            assert!(line.ends_with("grp15, grp16xx"));
        }
        other => panic!("{other:?}"),
    }
    // One more: refused, before any box.
    let over = groups(&list("grp16xxx"));
    assert_eq!(
        p.decide(&admin, NOW, Some(&longest), &over, 0),
        Decision::TooLong
    );
    // The review's case and the Global Constraints' example are shown whole now, from any
    // session; so are the longest names for the other account actions.
    for target in ["bob video,audio,admin", "bob admin,video"] {
        assert!(matches!(
            p.decide(&admin, NOW, Some(&longest), &groups(target), 0),
            Decision::Ask(_)
        ));
    }
    for (action, target) in [
        ("accounts.add", "abcdefghijklmnopqrstuvwxyz012345"),
        ("accounts.remove", "abcdefghijklmnopqrstuvwxyz012345 -r"),
        ("accounts.change", "abcdefghijklmnopqrstuvwxyz012345"),
    ] {
        let w = Wanted::from_request(action, target).unwrap();
        for s in [None, Some(&longest)] {
            assert!(
                matches!(p.decide(&admin, NOW, s, &w, 0), Decision::Ask(_)),
                "{action} {target}"
            );
        }
    }
    // Refused by the policy first: a guest learns nothing about the box.
    let guest = who(1001, &[], 8);
    assert_eq!(
        p.decide(&guest, Some(&[1001]), Some(&longest), &over, 0),
        Decision::Refused
    );
    // The log says why.
    assert_eq!(
        outcome_line(&groups("bob admin"), "test", &Outcome::TooLong),
        "accounts.groups bob admin for test: refused (too long to show in the box)"
    );
}

/// The line `privd` checks is the one `dispd` draws: the same form, wrapped by the same
/// [`sumi_style::admin_box::wrap`] (user-std/dispd/src/adminbox.rs).
#[test]
fn box_line_is_dispds() {
    let adminbox = include_str!("../../dispd/src/adminbox.rs");
    assert!(
        adminbox.contains("let line = format!(\"{} wants to {}\", view.program, view.action);")
    );
    assert!(adminbox.contains("let wrapped = admin_box::wrap(&line);"));
    assert!(adminbox.contains("const _: () = assert!(TEXT_MAX == admin_box::TEXT_MAX);"));
    assert_eq!(
        box_line("useradd", "add user bob"),
        "useradd wants to add user bob"
    );
}

/// Fix round 1, review I4: the account lock is taken only once the policy allows the request
/// (and the box can show it), before the box: a refused request never holds it, so no user
/// outside the policy can keep admins out with `BUSY`.
#[test]
fn refused_request_leaves_the_account_lock_free() {
    let p = privilege(SHIPPED);
    let mut c = AccountChanges::default();
    let add = Wanted::AddUser("bob".into());
    let guest = who(1001, &[], 8);
    let refused = p.decide(&guest, Some(&[1001]), Some(&session(3, 2)), &add, 0);
    assert_eq!(refused, Decision::Refused);
    assert_eq!(c.begin_if_allowed(8, &add, &refused), Ok(false));
    assert!(!c.busy(), "a refused request holds nothing");
    let long = Wanted::from_request("accounts.groups", "bob video,audio,admin").unwrap();
    assert_eq!(c.begin_if_allowed(8, &long, &Decision::TooLong), Ok(false));
    assert!(!c.busy());
    // Allowed: taken (a box follows), and a second is `BUSY`.
    let admin = who(1000, &[ADMIN], 7);
    let asked = p.decide(&admin, NOW, Some(&session(2, 4)), &add, 0);
    assert!(matches!(asked, Decision::Ask(_)));
    assert_eq!(c.begin_if_allowed(7, &add, &asked), Ok(true));
    assert!(c.busy());
    assert_eq!(c.begin_if_allowed(9, &add, &asked), Err(sumi_proto::BUSY));
    // What is no account change takes nothing and is not held up.
    assert_eq!(c.begin_if_allowed(9, &devctl(), &asked), Ok(false));
    let password = Wanted::SetPassword("guest".into());
    assert_eq!(c.begin_if_allowed(9, &password, &asked), Ok(false));
    c.not_granted(7);
    assert!(!c.busy());
}

/// Fix round 2, ruling 76-T2b-wire: an account change the three rows can show also fits the
/// prompt's wire. Sixteen groups with the longest executable label go through the whole path:
/// `decide` asks, and the `PROMPT` `privd` would send encodes and decodes to the same box.
#[test]
fn sixteen_groups_reach_the_box() {
    use sumi_proto::screen::{PROMPT_ACTION_MAX, Prompt};
    let p = privilege(SHIPPED);
    let admin = Who {
        image_tag: 0,
        ..who(1000, &[ADMIN], 7)
    };
    let mut names: Vec<String> = (1..16).map(|i| format!("grp{i:02}")).collect();
    names.push("grp16xx".into());
    let target = format!("bob {}", names.join(","));
    let wanted = Wanted::from_request("accounts.groups", &target).unwrap();
    let Decision::Ask(ask) = p.decide(&admin, NOW, Some(&session(2, u32::MAX)), &wanted, 0) else {
        panic!("sixteen groups are asked");
    };
    let user = "u".repeat(sumi_proto::screen::USER_MAX);
    let prompt = Prompt {
        ticket: ask.ticket,
        program: &ask.program,
        user: &user,
        action: &ask.action,
    };
    let mut buf = vec![0u8; 4096];
    let n = prompt
        .encode(&mut buf)
        .expect("the prompt carries the action");
    assert_eq!(Prompt::decode(&buf[..n]), Ok(prompt));
    // The wire holds any action the three rows show, in 4-byte characters.
    use sumi_style::admin_box::{ACTION_ROWS, TEXT_MAX};
    const { assert!(PROMPT_ACTION_MAX >= 4 * ACTION_ROWS * TEXT_MAX) };
    assert!(ask.action.len() <= PROMPT_ACTION_MAX);
}

/// Ruling 76-T2b-wire: what the box is asked must fit both bounds, its rows and the prompt's
/// bytes: a line that wraps into three rows only because the box drops the spaces at its
/// breaks can still be too many bytes for the wire, and is refused before the lock.
#[test]
fn box_shows_needs_rows_and_bytes() {
    use sumi_proto::screen::PROMPT_ACTION_MAX;
    assert!(box_shows("useradd", "add user bob"));
    let spaced = format!("a{}b", " ".repeat(PROMPT_ACTION_MAX));
    assert!(sumi_style::admin_box::fits(&box_line("useradd", &spaced)));
    assert!(!box_shows("useradd", &spaced));
    let long = "x ".repeat(100);
    assert!(!box_shows("useradd", &long));
    assert!(!box_shows(
        &"p".repeat(sumi_proto::screen::PROGRAM_MAX + 1),
        "add user bob"
    ));
}

/// `processes.list` (phase 7.6 Task 4c, spec §5.4: `ps -a`): an action with an empty target
/// (any other target is `BAD_MESSAGE`), no account change, whose box reads `list every
/// process`. The shipped policy asks an admin for a password and remembers it 5 minutes; the
/// test policy remembers nothing; a guest is refused before any box, and the log line has
/// two spaces where the empty target is (pre-flight A4, A17).
#[test]
fn processes_list_is_an_action() {
    let w = Wanted::from_request("processes.list", "").unwrap();
    assert_eq!(w, Wanted::ListProcesses);
    assert_eq!((w.action(), &*w.target()), ("processes.list", ""));
    assert_eq!(w.words(), "list every process");
    assert!(!w.is_account_change());
    for target in ["x", " ", "all", "-a"] {
        assert_eq!(
            Wanted::from_request("processes.list", target),
            Err(BAD_MESSAGE),
            "{target:?}"
        );
    }
    let admin = who(1000, &[ADMIN], 7);
    for (text, remember) in [(SHIPPED, 5 * 60 * SECOND), (TESTCONF, 0)] {
        let mut p = privilege(text);
        let rule = match p.decide(&admin, NOW, Some(&session(2, 4)), &w, 0) {
            Decision::Ask(ask) => {
                assert!(ask.rule.password);
                assert_eq!(ask.action, "list every process");
                ask.rule
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(rule.remember_ns, remember);
        p.granted(&admin, Some(&session(2, 4)), &w, &rule, 0);
        let again = p.decide(&admin, NOW, Some(&session(2, 4)), &w, SECOND);
        assert_eq!(
            matches!(again, Decision::Remembered(_)),
            remember > 0,
            "{again:?}"
        );
    }
    let guest = who(1001, &[], 8);
    assert_eq!(
        privilege(TESTCONF).decide(&guest, Some(&[1001]), Some(&session(3, 5)), &w, 0),
        Decision::Refused
    );
    assert_eq!(
        outcome_line(&w, "guest", &Outcome::RefusedPolicy),
        "processes.list  for guest: refused (policy)"
    );
}

/// A snapshot of [`PROCESS_LIST_MAX`] processes, each with the longest name and command line,
/// goes out in parts that each fit one channel message, the last marked, the entries in order;
/// none gives one empty last part. The parts fit the channel's queue, which `privd` fills
/// before `ps` reads.
#[test]
fn process_list_parts_fit() {
    use sumi_abi::{CHANNEL_QUEUE_MAX, MSG_MAX_BYTES, ProcessInfo};
    use sumi_proto::privilege::ProcessesPart;
    assert_eq!(PROCESS_LIST_MAX, 4096);
    let infos: Vec<ProcessInfo> = (0..PROCESS_LIST_MAX as u64)
        .map(|pid| {
            let mut info = ProcessInfo::EMPTY;
            info.pid = pid + 1;
            info.name = [b'n'; sumi_abi::SPAWN_NAME_MAX];
            info.name_len = sumi_abi::SPAWN_NAME_MAX as u32;
            info.cmdline = [b'c'; sumi_abi::SPAWN_CMDLINE_MAX];
            info.cmdline_len = sumi_abi::SPAWN_CMDLINE_MAX as u32;
            info
        })
        .collect();
    let parts = process_list_parts(&infos).unwrap();
    assert!(
        parts.len() > 1 && parts.len() <= CHANNEL_QUEUE_MAX,
        "{}",
        parts.len()
    );
    let mut got = Vec::new();
    for (i, bytes) in parts.iter().enumerate() {
        assert!(bytes.len() <= MSG_MAX_BYTES, "part {i}: {}", bytes.len());
        let part = ProcessesPart::decode(bytes).unwrap();
        assert_eq!(part.last, i + 1 == parts.len(), "part {i}");
        got.extend(part.infos());
    }
    assert_eq!(got, infos);
    let none = process_list_parts(&[]).unwrap();
    assert_eq!(none.len(), 1);
    let part = ProcessesPart::decode(&none[0]).unwrap();
    assert!(part.last && part.entries.is_empty());
}

/// Phase 7.6 Task 4c fix round 1 (review I1, ruling 76-T4c-snap): each unread process list is
/// a channel charged to `privd`, so one requesting app may hold at most
/// [`SNAPSHOTS_PER_APP`] (2) at once: a third is `BUSY` (refused before any box, logged), any
/// other app is not held up by it, and a list whose reader closed it frees a place; an end
/// for an app with none changes nothing. The refusal's line names the action (and, since
/// phase 11 milestone 4, says socket lists count too: `net_sockets_counts_against_the_snapshot_limit`).
#[test]
fn third_unread_process_list_is_busy() {
    assert_eq!(SNAPSHOTS_PER_APP, 2);
    let mut lists = Snapshots::default();
    assert!(!lists.full(7));
    assert_eq!(lists.admit(7), Ok(()));
    assert!(!lists.full(7));
    assert_eq!(lists.admit(7), Ok(()));
    assert!(lists.full(7));
    assert_eq!(lists.admit(7), Err(sumi_proto::BUSY));
    assert!(!lists.full(8));
    assert_eq!(lists.admit(8), Ok(()));
    // The reader closed one of app 7's: a place again, and only one.
    lists.ended(7);
    assert!(!lists.full(7));
    assert_eq!(lists.admit(7), Ok(()));
    assert_eq!(lists.admit(7), Err(sumi_proto::BUSY));
    // Both closed (the app ended): two places.
    lists.ended(7);
    lists.ended(7);
    assert_eq!(lists.admit(7), Ok(()));
    assert_eq!(lists.admit(7), Ok(()));
    lists.ended(9);
    assert!(!lists.full(9));
    assert_eq!(
        outcome_line(
            &Wanted::ListProcesses,
            "shelltest",
            &Outcome::Busy(snapshots_busy()),
        ),
        "processes.list  for shelltest: refused (2 unread process or socket lists of this session)"
    );
}

#[test]
fn kura_preparation_busy_is_a_refusal_before_any_prompt() {
    use sumi_proto::kura::{Op, Request};
    let mut request = Request::new(Op::Clean);
    request.volume = "/home/shelltest/private.txt".into();
    request.revision = 41;
    request.nonce = 9;
    let wanted = Wanted::from_request("kura.clean", &request.target()).unwrap();

    // Keep the full audit event without the cleanup path or any claim about a retry.
    let busy = kura_prepare_failure(BUSY);
    assert_eq!(
        outcome_line(&wanted, "shelltest", &busy),
        "kura.clean approved cleanup for shelltest: refused (Kura preparation busy)"
    );
    assert_eq!(busy, Outcome::Busy("Kura preparation busy".into()));
    assert_eq!(
        kura_prepare_failure(sumi_proto::NOT_FOUND),
        Outcome::NoTarget
    );
    for status in [
        BAD_MESSAGE,
        UNAVAILABLE,
        from_error(Error::AccessDenied),
        i32::MIN,
    ] {
        assert_eq!(
            kura_prepare_failure(status),
            Outcome::Failed("Kura plan rejected".into()),
            "status {status}"
        );
    }
}

/// Stage 6 pool maintenance (6I-5): one `kura.maintenance` action for status, check, scrub,
/// copies and protection, asked of `admin` with a password and never remembered. The target
/// privd shows is exactly the request `kurafsd` consumes. A check is approved only to start;
/// its polls (a token as the value) and the public state are never privd targets.
#[test]
fn kura_maintenance_requests() {
    use sumi_proto::kura::{Control, Op, Request};
    let mut requests = Vec::new();
    for op in [Op::PoolStatus, Op::Check, Op::Scrub] {
        let mut q = Request::new(op);
        if op == Op::Scrub {
            q.value = Control::Pause as u64;
            q.nonce = 9;
            q.revision = 41;
        }
        requests.push(q);
    }
    for (op, value) in [(Op::Copies, 2), (Op::Protect, Control::Start as u64)] {
        let mut q = Request::new(op);
        q.volume = "home/alice".into();
        q.value = value;
        q.nonce = 3;
        q.revision = 41;
        requests.push(q);
    }
    let mut q = Request::new(Op::Protection);
    q.volume = "home/alice".into();
    requests.push(q);
    // `kura system` (6L-3): the list, and the three changes on the record.
    requests.push(Request::new(Op::Systems));
    for (op, volume) in [
        (Op::SystemTry, "system/0123456789abcdef0123456789abcdef"),
        (Op::SystemKeep, ""),
        (Op::SystemDiscard, ""),
    ] {
        let mut q = Request::new(op);
        q.volume = volume.into();
        q.nonce = 4;
        q.revision = 41;
        requests.push(q);
    }
    let p = privilege(SHIPPED);
    let admin = who(1000, &[ADMIN], 5);
    let guest = who(1001, &[], 5);
    for q in requests {
        let target = q.target();
        let w = Wanted::from_request("kura.maintenance", &target).expect(&target);
        assert_eq!(
            w,
            Wanted::Kura {
                request: q.clone(),
                pid: 0
            }
        );
        assert_eq!(w.action(), "kura.maintenance");
        // The wrong action for the same target is refused.
        assert!(Wanted::from_request("kura.volume", &target).is_err());
        let Decision::Ask(ask) = p.decide(&admin, NOW, None, &w, 0) else {
            panic!("{target}")
        };
        assert!(ask.rule.password && ask.rule.remember_ns == 0);
        assert!(box_shows(&ask.program, &ask.action), "{}", ask.action);
        assert_eq!(p.decide(&guest, NOW, None, &w, 0), Decision::Refused);
    }
    let mut poll = Request::new(Op::Check);
    poll.value = 0x5eed;
    assert_eq!(
        Wanted::from_request("kura.maintenance", &poll.target()),
        Err(BAD_MESSAGE)
    );
    // A try names a system: `sys` or a staged one, nothing else.
    let mut q = Request::new(Op::SystemTry);
    q.nonce = 4;
    q.revision = 41;
    for volume in ["home/alice", "system/XYZ", ""] {
        q.volume = volume.into();
        assert!(
            Wanted::from_request("kura.maintenance", &q.target()).is_err(),
            "{volume}"
        );
    }
    q.volume = "sys".into();
    assert!(Wanted::from_request("kura.maintenance", &q.target()).is_ok());
    let health = Request::new(Op::Health).target();
    assert!(Wanted::from_request("kura.maintenance", &health).is_err());
    assert_eq!(
        Wanted::from_request("kura.health", &health),
        Err(UNSUPPORTED)
    );
}

/// Phase 9.11 K1c (owner decision 11): Shut down… before login names its administrator by
/// the typed name, verified and checked against the policy with `accountd`'s groups now; an
/// unknown name, a non-administrator and a wrong password are refused alike, and no stamp,
/// session or ticket plays a part.
#[test]
fn power_before_login_needs_a_verified_administrator() {
    for text in [SHIPPED, TESTCONF] {
        let p = privilege(text);
        for restart in [false, true] {
            let wanted = Wanted::Power { restart };
            // The administrator, with the right password.
            let mut asked = Vec::new();
            let admits = |uid: u32, g: &[u32]| p.admits(&wanted, uid, g);
            let got = power_before_login(
                "jeff",
                |n| {
                    asked.push(n.to_string());
                    Ok(Some(1000))
                },
                |uid| (uid == 1000).then(|| vec![1000, ADMIN]),
                admits,
            );
            assert_eq!(got, Ok(1000));
            assert_eq!(asked, ["jeff"], "the typed name, and only it, is verified");
            // A wrong password, or an unknown name (`accountd` refuses both alike).
            assert_eq!(
                power_before_login("jeff", |_| Ok(None), |_| unreachable!(), admits),
                Err(Refusal::Password)
            );
            // The right password of someone not in `admin` now (taken out since login too).
            assert_eq!(
                power_before_login("guest", |_| Ok(Some(1001)), |_| Some(vec![1001]), admits),
                Err(Refusal::Policy)
            );
            // No answer on the groups passes no group test; nor does a failed check.
            assert!(matches!(
                power_before_login("jeff", |_| Ok(Some(1000)), |_| None, admits),
                Err(Refusal::Failed(_))
            ));
            assert!(matches!(
                power_before_login(
                    "jeff",
                    |_| Err("verify: UNAVAILABLE".into()),
                    |_| unreachable!(),
                    admits
                ),
                Err(Refusal::Failed(_))
            ));
            // A name no account may have is refused before anything is asked.
            for name in ["", "Not A Name", "a/b", "x\n"] {
                assert_eq!(
                    power_before_login(name, |_| unreachable!(), |_| unreachable!(), admits),
                    Err(Refusal::BadName)
                );
            }
        }
    }
}

/// The ask carries only the fixed actions (decision 2), its log line names the administrator
/// only once granted, and the refusal waits logind's failure delay.
#[test]
fn power_before_login_actions_lines_and_delay() {
    use sumi_proto::screen::power::{ACTION_POWER_OFF, ACTION_REBOOT};
    assert_eq!(REFUSAL_DELAY_NS, 2 * SECOND);
    assert_eq!(
        power_wanted(ACTION_POWER_OFF),
        Ok(Wanted::Power { restart: false })
    );
    assert_eq!(
        power_wanted(ACTION_REBOOT),
        Ok(Wanted::Power { restart: true })
    );
    for bad in [0, 3, 255] {
        assert_eq!(power_wanted(bad), Err(BAD_MESSAGE));
    }
    let off = Wanted::Power { restart: false };
    assert_eq!(
        before_login_line(&off, Ok("jeff")),
        "system.power shutdown before login for jeff: granted (password)"
    );
    for r in [Refusal::BadName, Refusal::Password, Refusal::Policy] {
        assert_eq!(
            before_login_line(&Wanted::Power { restart: true }, Err(&r)),
            "system.power reboot before login: refused"
        );
    }
    assert_eq!(
        before_login_line(&off, Err(&Refusal::Failed("groups: no answer".into()))),
        "system.power shutdown before login: refused (groups: no answer)"
    );
}

/// Only `dispd`, by the stamp noted when it took the route, is heard on it: another stamp,
/// a message with handles, an event (`txid` 0) or anything but `ASK` is refused.
#[test]
fn only_dispds_stamp_is_heard_on_the_power_route() {
    use sumi_abi::Stamp;
    use sumi_proto::header::set_txid;
    use sumi_proto::screen::power::{ACTION_REBOOT, Ask};
    let dispd = Stamp {
        pid: 40,
        app: 4,
        uid: 0,
        ..Stamp::default()
    };
    let mut buf = [0u8; 128];
    let n = Ask {
        action: ACTION_REBOOT,
        name: "jeff",
        password: b"pw",
    }
    .encode(&mut buf)
    .unwrap();
    set_txid(&mut buf[..n], 3).unwrap();
    let (h, ask) = route_ask(&dispd, &dispd, 0, &buf[..n]).unwrap();
    assert_eq!((h.txid, ask.action, ask.name), (3, ACTION_REBOOT, "jeff"));
    // Another process (even one with dispd's uid and app), or one that also sends handles.
    for other in [
        Stamp { pid: 41, ..dispd },
        Stamp { app: 5, ..dispd },
        Stamp { uid: 1000, ..dispd },
    ] {
        assert_eq!(
            route_ask(&dispd, &other, 0, &buf[..n]).err(),
            Some(BAD_MESSAGE)
        );
    }
    assert_eq!(
        route_ask(&dispd, &dispd, 1, &buf[..n]).err(),
        Some(BAD_MESSAGE)
    );
    set_txid(&mut buf[..n], 0).unwrap();
    assert_eq!(
        route_ask(&dispd, &dispd, 0, &buf[..n]).err(),
        Some(BAD_MESSAGE)
    );
    // A `REQUEST` written on the route is not an ask.
    let mut req = [0u8; 128];
    let m = sumi_proto::privilege::Request {
        action: sumi_proto::privilege::SYSTEM_POWER,
        target: "shutdown",
    }
    .encode(&mut req)
    .unwrap();
    set_txid(&mut req[..m], 4).unwrap();
    assert_eq!(
        route_ask(&dispd, &dispd, 0, &req[..m]).err(),
        Some(BAD_MESSAGE)
    );
}

/// A port with a leading zero is refused, as `sumi-config` does: `tcp:022` is not `tcp:22`.
#[test]
fn net_listen_refuses_leading_zeros() {
    for target in ["tcp:022", "udp:08", "tcp:00", "tcp:0080", "tcp:01"] {
        assert_eq!(
            Wanted::from_request("net.listen", target),
            Err(BAD_MESSAGE),
            "{target:?}"
        );
    }
    assert!(Wanted::from_request("net.listen", "tcp:22").is_ok());
    assert!(Wanted::from_request("net.listen", "udp:65535").is_ok());
}

/// Phase 11 R4 through `privd`: a remembered `devices.restart`, `net.listen` and
/// `net.configure` covers only its target; `run-as-root` and `processes.list` stay by action.
#[test]
fn remembered_approvals_name_their_target() {
    let mut p = privilege(SHIPPED);
    let user = who(1000, &[ADMIN], 77);
    let s = session(2, 4);
    let listen = |t: &str| Wanted::from_request("net.listen", t).unwrap();
    let pairs = [
        (
            Wanted::Restart("i8042".into()),
            Wanted::Restart("rtc".into()),
        ),
        (listen("tcp:8080"), listen("tcp:8081")),
        (listen("tcp:9090"), listen("udp:9090")),
        (
            Wanted::from_request("net.configure", "net0").unwrap(),
            Wanted::from_request("net.configure", "net1").unwrap(),
        ),
    ];
    for (granted, other) in &pairs {
        let Decision::Ask(ask) = p.decide(&user, NOW, Some(&s), granted, 0) else {
            panic!("asks first: {granted:?}");
        };
        p.granted(&user, Some(&s), granted, &ask.rule, SECOND);
        assert!(matches!(
            p.decide(&user, NOW, Some(&s), granted, 2 * SECOND),
            Decision::Remembered(_)
        ));
        assert!(matches!(
            p.decide(&user, NOW, Some(&s), other, 2 * SECOND),
            Decision::Ask(_)
        ));
    }
    // By action alone: a second program under `run-as-root` is covered.
    let root = |prog: &str| Wanted::run_as_root(prog, &[]).unwrap();
    let Decision::Ask(ask) = p.decide(&user, NOW, Some(&s), &root("devctl"), 0) else {
        panic!("asks first: run-as-root")
    };
    p.granted(&user, Some(&s), &root("devctl"), &ask.rule, SECOND);
    assert!(matches!(
        p.decide(&user, NOW, Some(&s), &root("env"), 2 * SECOND),
        Decision::Remembered(_)
    ));
    // `processes.list` has no target: remembered by action as well.
    let list = Wanted::ListProcesses;
    let Decision::Ask(ask) = p.decide(&user, NOW, Some(&s), &list, 0) else {
        panic!()
    };
    p.granted(&user, Some(&s), &list, &ask.rule, SECOND);
    assert!(matches!(
        p.decide(&user, NOW, Some(&s), &list, 2 * SECOND),
        Decision::Remembered(_)
    ));
}

/// Phase 11 milestone 4 Task 5 (plan decision 5): `net.sockets` has an empty target (any other
/// is `BAD_MESSAGE`), is no account change, and its box reads `list every program's network
/// connections`, a line the box shows whole with the longest program it can name.
#[test]
fn net_sockets_box_line() {
    let w = Wanted::from_request("net.sockets", "").unwrap();
    assert_eq!(w, Wanted::ListSockets);
    assert_eq!((w.action(), &*w.target()), ("net.sockets", ""));
    assert_eq!(w.words(), "list every program's network connections");
    assert!(!w.is_account_change());
    for target in ["x", " ", "all", "-a", "net0"] {
        assert_eq!(
            Wanted::from_request("net.sockets", target),
            Err(BAD_MESSAGE),
            "{target:?}"
        );
    }
    assert!(box_shows(LONGEST_PROGRAM, &w.words()));
    for name in sumi_abi::SYSTEM_IMAGES {
        assert!(box_shows(name, &w.words()), "{name}");
    }
    let admin = who(1000, &[ADMIN], 7);
    for text in [SHIPPED, TESTCONF] {
        match privilege(text).decide(&admin, NOW, Some(&session(2, 4)), &w, 0) {
            Decision::Ask(ask) => {
                assert!(ask.rule.password);
                assert_eq!(ask.action, "list every program's network connections");
            }
            other => panic!("{other:?}"),
        }
    }
}

/// What `privd` writes on a `net.sockets` grant's channel: one `SocketList` message, built
/// from `netd`'s answer to `Sockets`, the same rows, which fits one channel message at
/// `MAX_SOCKETS` rows of the longest shape; nothing else follows it (the reader reads one
/// message). An answer that is not an `OK` `SocketList` gives nothing: `netd`'s own refusal is
/// passed on, as for its grants, and anything else is `BAD_MESSAGE`.
#[test]
fn net_sockets_writes_one_snapshot_and_nothing_after() {
    use sumi_abi::MSG_MAX_BYTES;
    use sumi_proto::net::{Kind, MAX_SOCKETS, SocketList, SocketRow, Sockets};
    let row = |i: usize| SocketRow {
        app: u64::MAX - i as u64,
        kind: [Kind::TcpStream, Kind::TcpListener, Kind::Udp, Kind::Echo][i % 4],
        local: ([10, 0, 2, 15], 1 + i as u16),
        peer: Some(([192, 168, 1, (i % 256) as u8], 65535)),
        state: (i % 256) as u8,
    };
    let full = SocketList {
        sockets: (0..MAX_SOCKETS).map(row).collect(),
    };
    for list in [full, SocketList { sockets: vec![] }] {
        let mut reply = vec![0u8; MSG_MAX_BYTES];
        let n = list.encode(&mut reply).unwrap();
        // `netd`'s reply carries the txid of `privd`'s call; the snapshot is a message of its
        // own.
        sumi_proto::header::set_txid(&mut reply[..n], 41).unwrap();
        let message = socket_list_snapshot(OK, &reply[..n]).unwrap();
        assert!(message.len() <= MSG_MAX_BYTES, "{}", message.len());
        assert_eq!(Header::decode(&message).unwrap().txid, 0);
        assert_eq!(SocketList::decode(&message), Ok(list));
    }
    // A refusal, a request, a truncated body: nothing is written.
    let mut buf = vec![0u8; 64];
    let n = Sockets.encode(&mut buf).unwrap();
    assert_eq!(socket_list_snapshot(OK, &buf[..n]), Err(BAD_MESSAGE));
    let mut reply = vec![0u8; MSG_MAX_BYTES];
    let n = SocketList {
        sockets: vec![row(0)],
    }
    .encode(&mut reply)
    .unwrap();
    assert_eq!(socket_list_snapshot(OK, &reply[..n - 1]), Err(BAD_MESSAGE));
    for status in [UNAVAILABLE, BUSY] {
        let refusal = Header::new(sumi_proto::net::SOCKETS).reply(status);
        let mut buf = vec![0u8; 64];
        let n = refusal.encode(&mut buf).unwrap();
        assert_eq!(socket_list_snapshot(status, &buf[..n]), Err(status));
    }
    // A refusal's status is believed even over a list.
    assert_eq!(socket_list_snapshot(BUSY, &reply[..n]), Err(BUSY));
}

/// `net.sockets` makes a snapshot as `processes.list` does: both count against the same
/// [`SNAPSHOTS_PER_APP`] unread per requesting app ([`Wanted::is_snapshot`]), so two unread
/// process lists keep a socket list back and the other way round; the refusal names the
/// action.
#[test]
fn net_sockets_counts_against_the_snapshot_limit() {
    assert!(Wanted::ListSockets.is_snapshot());
    assert!(Wanted::ListProcesses.is_snapshot());
    for other in [
        devctl(),
        Wanted::Restart("i8042".into()),
        Wanted::from_request("net.listen", "tcp:8080").unwrap(),
        Wanted::from_request("net.configure", "net0").unwrap(),
    ] {
        assert!(!other.is_snapshot(), "{other:?}");
    }
    let mut lists = Snapshots::default();
    assert_eq!(lists.admit(7), Ok(()));
    assert_eq!(lists.admit(7), Ok(()));
    assert!(lists.full(7));
    lists.ended(7);
    assert!(!lists.full(7));
    assert_eq!(
        outcome_line(
            &Wanted::ListSockets,
            "shelltest",
            &Outcome::Busy(snapshots_busy()),
        ),
        "net.sockets  for shelltest: refused (2 unread process or socket lists of this session)"
    );
}

/// Only the policy's `net.sockets` line lets anyone ask: a guest is refused before any box by
/// both files, and a policy without the line refuses an admin too.
#[test]
fn net_sockets_refused_without_policy() {
    let w = Wanted::ListSockets;
    let guest = who(1001, &[], 8);
    for text in [SHIPPED, TESTCONF] {
        assert_eq!(
            privilege(text).decide(&guest, Some(&[1001]), Some(&session(3, 5)), &w, 0),
            Decision::Refused
        );
    }
    let without = "processes.list group=admin password=yes remember=5m\n";
    let admin = who(1000, &[ADMIN], 7);
    assert_eq!(
        privilege(without).decide(&admin, NOW, Some(&session(2, 4)), &w, 0),
        Decision::Refused
    );
    assert_eq!(
        outcome_line(&w, "guest", &Outcome::RefusedPolicy),
        "net.sockets  for guest: refused (policy)"
    );
}

/// `net.sockets` has no target, so an approval is remembered by the action alone: 5 minutes in
/// the shipped file (as `processes.list`), never in the login boot's.
#[test]
fn net_sockets_remembered_by_action() {
    let w = Wanted::ListSockets;
    let admin = who(1000, &[ADMIN], 7);
    let s = session(2, 4);
    for (text, remember) in [(SHIPPED, 5 * 60 * SECOND), (TESTCONF, 0)] {
        let mut p = privilege(text);
        let Decision::Ask(ask) = p.decide(&admin, NOW, Some(&s), &w, 0) else {
            panic!("asks first")
        };
        assert_eq!(ask.rule.remember_ns, remember);
        p.granted(&admin, Some(&s), &w, &ask.rule, SECOND);
        let again = p.decide(&admin, NOW, Some(&s), &w, 2 * SECOND);
        assert_eq!(
            matches!(again, Decision::Remembered(_)),
            remember > 0,
            "{again:?}"
        );
    }
    // Remembered under the action alone: no target is named.
    assert_eq!(remember_target(&w), None);
}
