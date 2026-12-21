use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::{Error, Policy, REMEMBER_MAX, Remember, Rule, parse};

const SECOND: u64 = 1_000_000_000;
const MINUTE: u64 = 60 * SECOND;

/// The shipped file, as `user/conf/policy.conf` holds it.
const SHIPPED: &str = include_str!("../../../user/conf/policy.conf");
/// The login boot's.
const TEST: &str = include_str!("../../../user/testconf/policy.conf");

/// The test accounts' names (`user/testconf/accounts`): root 0, test 1000, guest 1001; the
/// groups root 0, admin 10, test 1000, guest 1001.
fn uid_of(name: &str) -> Option<u32> {
    match name {
        "root" => Some(0),
        "test" => Some(1000),
        "guest" => Some(1001),
        _ => None,
    }
}

fn gid_of(name: &str) -> Option<u32> {
    match name {
        "root" => Some(0),
        "admin" => Some(10),
        "test" => Some(1000),
        "guest" => Some(1001),
        _ => None,
    }
}

fn resolved(text: &str) -> Policy {
    let mut p = parse(text).expect("the policy parses");
    assert_eq!(p.resolve(uid_of, gid_of), Vec::<String>::new());
    p
}

/// The shipped file: the spec's three lines (§16.5), each for `admin`, with a password, two
/// remembered for 5 minutes.
#[test]
fn parse_shipped_policy() {
    let p = parse(SHIPPED).expect("the shipped policy parses");
    type Seen<'a> = (&'a str, Option<&'a str>, Option<&'a str>, bool, u64);
    let lines: Vec<Seen<'_>> = p
        .lines()
        .iter()
        .map(|l| {
            (
                l.action.as_str(),
                l.user.as_deref(),
                l.group.as_deref(),
                l.rule.password,
                l.rule.remember_ns,
            )
        })
        .collect();
    assert_eq!(
        lines,
        [
            ("devices.restart", None, Some("admin"), true, 5 * MINUTE),
            ("accounts.change", None, Some("admin"), true, 0),
            // Phase 7.6 (spec §5.2): the three account actions, as `accounts.change`.
            ("accounts.add", None, Some("admin"), true, 0),
            ("accounts.remove", None, Some("admin"), true, 0),
            ("kura.usage", None, Some("admin"), true, 0),
            ("kura.snap", None, Some("admin"), true, 0),
            ("kura.quota", None, Some("admin"), true, 0),
            ("kura.volume", None, Some("admin"), true, 0),
            ("kura.clean", None, Some("admin"), true, 0),
            ("kura.purge", None, Some("admin"), true, 0),
            // Stage 6 (6I-5): pool maintenance, never remembered, as the other kura lines.
            ("kura.maintenance", None, Some("admin"), true, 0),
            ("accounts.groups", None, Some("admin"), true, 0),
            ("run-as-root", None, Some("admin"), true, 5 * MINUTE),
            // Phase 7.6 (spec §5.4): `ps -a`, remembered as `run-as-root` (ruling 76-C7).
            ("processes.list", None, Some("admin"), true, 5 * MINUTE),
            // Phase 11 (spec §5.4): listen and configure grants from `netd`.
            ("net.listen", None, Some("admin"), true, 5 * MINUTE),
            ("net.configure", None, Some("admin"), true, 5 * MINUTE),
            // Phase 11 milestone 4 (plan decision 5): `net`'s every-app socket list,
            // remembered as `processes.list`.
            ("net.sockets", None, Some("admin"), true, 5 * MINUTE),
        ]
    );
    // The test policy: the same lines, remembering nothing (ruling K24).
    let t = parse(TEST).expect("the test policy parses");
    assert_eq!(t.lines().len(), p.lines().len());
    for (shipped, test) in p.lines().iter().zip(t.lines()) {
        assert_eq!(shipped.action, test.action);
        assert_eq!(shipped.group, test.group);
        assert!(test.rule.password);
        assert_eq!(test.rule.remember_ns, 0, "{}", test.action);
    }
}

/// A member of `admin` may restart a driver, with a password; someone else may not.
#[test]
fn admin_may_others_may_not() {
    let p = resolved(SHIPPED);
    let rule = p.decide("devices.restart", 1000, &[1000, 10]).unwrap();
    assert!(rule.password);
    assert_eq!(rule.remember_ns, 5 * MINUTE);
    assert_eq!(rule.line, 10);
    assert_eq!(p.decide("devices.restart", 1001, &[1001]), None);
    // An action no line names: refused.
    assert_eq!(p.decide("devices.format", 1000, &[1000, 10]), None);
}

/// The first line that matches decides, even if a later one would say otherwise.
#[test]
fn first_match_wins() {
    let p = resolved(
        "run-as-root user=root password=no\n\
         run-as-root group=admin password=yes remember=30s\n\
         run-as-root group=test password=no\n",
    );
    assert_eq!(
        p.decide("run-as-root", 0, &[0]),
        Some(Rule {
            password: false,
            remember_ns: 0,
            line: 1
        })
    );
    // `test` is in `admin` and `test`: the admin line comes first.
    assert_eq!(
        p.decide("run-as-root", 1000, &[1000, 10]),
        Some(Rule {
            password: true,
            remember_ns: 30 * SECOND,
            line: 2
        })
    );
    // In `test` only: the third.
    assert_eq!(
        p.decide("run-as-root", 1000, &[1000]).map(|r| r.line),
        Some(3)
    );
    // A line with both a user and a group needs both; one with neither matches anyone.
    let both = resolved("x user=test group=admin\ny\n");
    assert!(both.decide("x", 1000, &[10]).is_some());
    assert!(both.decide("x", 1000, &[1000]).is_none());
    assert!(both.decide("x", 1001, &[10]).is_none());
    assert_eq!(
        both.decide("y", 4242, &[]),
        Some(Rule {
            password: true,
            remember_ns: 0,
            line: 2
        }),
        "no key: anyone, with a password, remembered never"
    );
}

/// No line for the action, or none that matches the user: refused.
#[test]
fn no_match_refused() {
    let p = resolved(SHIPPED);
    for action in ["devices.restart", "accounts.change", "run-as-root"] {
        assert_eq!(p.decide(action, 1001, &[1001]), None, "{action}");
    }
    assert_eq!(p.decide("", 1000, &[10]), None);
    assert_eq!(resolved("").decide("run-as-root", 0, &[0]), None);
    assert_eq!(
        resolved("# nothing\n\n").decide("run-as-root", 0, &[0]),
        None
    );
}

/// Root asks the same way (spec §16.5): the shipped file has no line for it, so root, not in
/// `admin`, is refused; a policy may say `user=root password=no`.
#[test]
fn root_asks_too() {
    let p = resolved(SHIPPED);
    for action in ["devices.restart", "accounts.change", "run-as-root"] {
        assert_eq!(p.decide(action, 0, &[0]), None, "{action}");
    }
    // In `admin`, root asks with a password like anyone.
    assert!(p.decide("run-as-root", 0, &[0, 10]).unwrap().password);
}

/// A name that does not resolve is reported and matches nobody (never "anyone").
#[test]
fn unknown_names_match_nobody() {
    let mut p = parse("x group=wheel\nx user=nobody\nx user=test\n").unwrap();
    let mut missing = p.resolve(uid_of, gid_of);
    missing.sort();
    assert_eq!(missing, ["group wheel", "user nobody"]);
    assert_eq!(p.decide("x", 1001, &[1001]), None);
    assert_eq!(p.decide("x", 1000, &[1000]).map(|r| r.line), Some(3));
    // Before `resolve`, nothing with a name matches.
    let unresolved = parse("x group=admin\n").unwrap();
    assert_eq!(unresolved.decide("x", 1000, &[10]), None);
}

/// Bad lines are refused with their line number (from 1).
#[test]
fn bad_lines_have_line_numbers() {
    let cases: &[(&str, usize, Error)] = &[
        ("x colour=red\n", 1, Error::UnknownKey),
        ("# c\n\nx password=maybe\n", 3, Error::Value),
        ("x remember=5h\n", 1, Error::Value),
        ("x remember=m\n", 1, Error::Value),
        ("x remember=-1s\n", 1, Error::Value),
        ("x remember=99999999999999999999s\n", 1, Error::Value),
        ("x group=admin group=test\n", 1, Error::Twice),
        ("x user=\n", 1, Error::Value),
        ("x group\n", 1, Error::Value),
        ("y\nBad.Action\n", 2, Error::Action),
        ("a/b\n", 1, Error::Action),
        ("x user=a:b\n", 1, Error::Value),
    ];
    for &(text, line, error) in cases {
        assert_eq!(parse(text), Err((line, error)), "{text:?}");
    }
    // `remember` past a day is refused; a day is fine.
    assert_eq!(parse("x remember=1441m\n"), Err((1, Error::Value)));
    let day = parse("x remember=1440m\n").unwrap();
    assert_eq!(day.lines()[0].rule.remember_ns, REMEMBER_MAX);
    // Comments after a line, tabs and runs of blanks.
    let p = parse("x\tgroup=admin    password=no  # why\n").unwrap();
    assert_eq!(p.lines()[0].group.as_deref(), Some("admin"));
    assert!(!p.lines()[0].rule.password);
}

/// Any text at all: an error or a policy, never a panic.
#[test]
fn any_text_never_panics() {
    let mut x: u64 = 0x5EED_9011;
    let alphabet = b"ab.=-# \t\nusergoupasswdremb0123456789smyno\xc3\xa9";
    for _ in 0..10_000 {
        let mut text = Vec::new();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let len = (x % 80) as usize;
        for _ in 0..len {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            text.push(alphabet[(x % alphabet.len() as u64) as usize]);
        }
        let text = String::from_utf8_lossy(&text).to_string();
        if let Ok(mut p) = parse(&text) {
            let _ = p.resolve(uid_of, gid_of);
            let _ = p.decide("x", 0, &[0]);
        }
    }
}

/// `remember` is per session and per action: granted in session 1, it does not cover session
/// 2, nor another action in session 1.
#[test]
fn remember_per_session() {
    let p = resolved(SHIPPED);
    let rule = p.decide("devices.restart", 1000, &[10]).unwrap();
    let mut r = Remember::default();
    assert!(!r.covers(1, "devices.restart", None, 0));
    r.grant(1, "devices.restart", None, 10 * SECOND, &rule);
    assert!(r.covers(1, "devices.restart", None, 11 * SECOND));
    assert!(!r.covers(2, "devices.restart", None, 11 * SECOND));
    assert!(!r.covers(1, "run-as-root", None, 11 * SECOND));
    // `remember=0` remembers nothing.
    let never = p.decide("accounts.change", 1000, &[10]).unwrap();
    r.grant(3, "accounts.change", None, 0, &never);
    assert!(!r.covers(3, "accounts.change", None, 0));
    // A session that ends forgets.
    r.forget(1);
    assert!(!r.covers(1, "devices.restart", None, 11 * SECOND));
}

/// `remember=5m` runs out 5 minutes after the grant, and a grant again renews it.
#[test]
fn remember_expires() {
    let rule = Rule {
        password: true,
        remember_ns: 5 * MINUTE,
        line: 1,
    };
    let mut r = Remember::default();
    r.grant(1, "run-as-root", None, MINUTE, &rule);
    assert!(r.covers(1, "run-as-root", None, 6 * MINUTE - 1));
    assert!(!r.covers(1, "run-as-root", None, 6 * MINUTE));
    r.grant(1, "run-as-root", None, 7 * MINUTE, &rule);
    assert!(r.covers(1, "run-as-root", None, 11 * MINUTE));
    // A clock near its end: no overflow.
    r.grant(1, "run-as-root", None, u64::MAX - 1, &rule);
    assert!(r.covers(1, "run-as-root", None, u64::MAX - 1));
}

/// It holds at most `Remember::<u32>::MAX` grants: the oldest give way (and expired ones go first).
#[test]
fn remember_is_bounded() {
    let rule = Rule {
        password: true,
        remember_ns: MINUTE,
        line: 1,
    };
    let mut r = Remember::default();
    for s in 0..(Remember::<u32>::MAX as u32 + 10) {
        r.grant(s + 1, "x", None, u64::from(s), &rule);
    }
    assert_eq!(r.len(), Remember::<u32>::MAX);
    assert!(!r.covers(1, "x", None, 100), "the oldest gave way");
    assert!(r.covers(Remember::<u32>::MAX as u32 + 10, "x", None, 100));
}

/// Final review I2: a name not found at start is looked up again later: `resolve` asks only
/// for the names still missing, keeps what it found, and `unresolved` says which remain.
#[test]
fn resolve_again_finds_the_rest() {
    let mut p = parse("x group=admin\ny user=test\nz\n").unwrap();
    assert_eq!(
        p.unresolved(),
        (vec!["test".to_string()], vec!["admin".to_string()])
    );
    // `accountd` was not there: nothing found, nothing matches.
    let missing = p.resolve(|_| None, |_| None);
    assert_eq!(missing, ["group admin", "user test"]);
    assert_eq!(p.decide("x", 1000, &[10]), None);
    assert_eq!(
        p.unresolved(),
        (vec!["test".to_string()], vec!["admin".to_string()])
    );
    // The user is found, the group still not.
    assert_eq!(p.resolve(uid_of, |_| None), ["group admin"]);
    assert_eq!(p.decide("y", 1000, &[]).map(|r| r.line), Some(2));
    assert_eq!(p.unresolved(), (vec![], vec!["admin".to_string()]));
    // Then the group: a found name is not asked for again.
    let asked = core::cell::Cell::new(0);
    let uid_again = |n: &str| {
        asked.set(asked.get() + 1);
        uid_of(n)
    };
    assert_eq!(p.resolve(uid_again, gid_of), Vec::<String>::new());
    assert_eq!(asked.get(), 0);
    assert_eq!(p.decide("x", 1000, &[10]).map(|r| r.line), Some(1));
    assert_eq!(p.unresolved(), (vec![], vec![]));
}

/// Task 5 review M2: `remember` is keyed by what the caller names (`privd`: the requester's
/// app and uid), so another user, or a later session that reuses a session number, is not
/// covered.
#[test]
fn remember_by_app_and_user() {
    let p = resolved(SHIPPED);
    let rule = p.decide("run-as-root", 1000, &[10]).unwrap();
    let mut r = Remember::default();
    r.grant((24_u64, 1000_u32), "run-as-root", None, 0, &rule);
    assert!(r.covers((24, 1000), "run-as-root", None, SECOND));
    assert!(!r.covers((24, 1001), "run-as-root", None, SECOND));
    assert!(!r.covers((31, 1000), "run-as-root", None, SECOND));
}

/// Phase 11 R4: with a target, a remembered grant covers only that action and target; with
/// none, the action alone (`run-as-root`, `processes.list`).
#[test]
fn remembered_approval_covers_only_its_target() {
    let p = resolved(SHIPPED);
    let rule = p.decide("devices.restart", 1000, &[10]).unwrap();
    let mut r = Remember::default();
    for (action, granted, other) in [
        ("devices.restart", "i8042", "rtc"),
        ("net.listen", "tcp:8080", "tcp:8081"),
        ("net.configure", "net0", "net1"),
    ] {
        r.grant(1, action, Some(granted), SECOND, &rule);
        assert!(r.covers(1, action, Some(granted), 2 * SECOND), "{action}");
        assert!(!r.covers(1, action, Some(other), 2 * SECOND), "{action}");
        assert!(!r.covers(1, action, None, 2 * SECOND), "{action}");
        assert!(!r.covers(2, action, Some(granted), 2 * SECOND), "{action}");
    }
    // The same port on another protocol is another target; another action is another grant.
    assert!(!r.covers(1, "net.listen", Some("udp:8080"), 2 * SECOND));
    assert!(!r.covers(1, "net.configure", Some("tcp:8080"), 2 * SECOND));
    // A grant of one target does not replace another's: both stay covered.
    r.grant(1, "net.listen", Some("tcp:8081"), SECOND, &rule);
    assert!(r.covers(1, "net.listen", Some("tcp:8080"), 2 * SECOND));
    assert!(r.covers(1, "net.listen", Some("tcp:8081"), 2 * SECOND));
    // No target: by action alone, as before.
    r.grant(1, "run-as-root", None, SECOND, &rule);
    assert!(r.covers(1, "run-as-root", None, 2 * SECOND));
    r.grant(1, "processes.list", None, SECOND, &rule);
    assert!(r.covers(1, "processes.list", None, 2 * SECOND));
}
