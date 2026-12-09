//! Host tests: the files round-trip and refuse what breaks their rules, hashes keep their
//! costs, a name with no hash takes the dummy path, the accounts' queries and changes, and the
//! rate limit (Review Focus 1, invariant A2).

use std::string::{String, ToString};
use std::vec;
use std::vec::Vec;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use crate::files::{self, Line, parse_group, parse_hashes, parse_passwd};
use crate::limit::{self, Decision, Gate, Limiter, Submitted};
use crate::*;

const SECOND: u64 = 1_000_000_000;

fn user(name: &str, uid: u32, gid: u32) -> User {
    User {
        name: name.to_string(),
        uid,
        gid,
        full_name: "A Person".to_string(),
        home: std::format!("/home/{name}"),
        shell: "/boot/bin/fude".to_string(),
    }
}

/// The cheapest costs Argon2 takes, for tests that hash many times.
const CHEAP: Cost = Cost {
    m_kib: 64,
    t: 1,
    p: 1,
};

const PASSWD: &str = "root:0:0:root:/home/root:/boot/bin/fude\n\
                      test:1000:1000:Test User:/home/test:/boot/bin/fude\n\
                      guest:1001:1001::/home/guest:/boot/bin/fude\n";
const GROUP: &str = "root:0:\nadmin:10:test\ntest:1000:\nguest:1001:\n";

#[test]
fn passwd_round_trips() {
    let users = parse_passwd(PASSWD).unwrap();
    assert_eq!(users.len(), 3);
    assert_eq!(users[1], {
        let mut u = user("test", 1000, 1000);
        u.full_name = "Test User".to_string();
        u
    });
    assert_eq!(users[2].full_name, "");
    assert_eq!(files::write_passwd(&users), PASSWD);
    let groups = parse_group(GROUP).unwrap();
    assert_eq!(groups[1].members, ["test"]);
    assert!(groups[0].members.is_empty());
    assert_eq!(files::write_group(&groups), GROUP);
    let hashes = vec![
        ("root".to_string(), String::new()),
        (
            "test".to_string(),
            "$argon2id$v=19$m=64,t=1,p=1$c2FsdA$aGFzaA".to_string(),
        ),
    ];
    let text = files::write_hashes(&hashes);
    assert_eq!(parse_hashes(&text).unwrap(), hashes);
    // Comments and blank lines are skipped, and count as lines.
    let commented = std::format!("# users\n\n{PASSWD}");
    assert_eq!(parse_passwd(&commented).unwrap(), users);
}

#[test]
fn bad_name_rejected_with_line() {
    for name in ["", "Test", "1abc", "a b", "a.b", "é", &"a".repeat(33)] {
        assert!(!files::valid_name(name), "{name:?}");
    }
    for name in ["a", "_", "a-b_9", &"a".repeat(32)] {
        assert!(files::valid_name(name), "{name:?}");
    }
    let text = std::format!("{PASSWD}Bad:1002:1002::/home/x:/boot/bin/fude\n");
    assert_eq!(
        parse_passwd(&text),
        Err(Line {
            line: 4,
            why: "bad user name"
        })
    );
    let refused = |text: &str, line: u32, why: &'static str| {
        assert_eq!(parse_passwd(text), Err(Line { line, why }), "{text:?}");
    };
    refused("a:1:1::/h:/s:extra\n", 1, "not six fields");
    refused("a:1:1::/h\n", 1, "not six fields");
    refused("a:x:1::/h:/s\n", 1, "bad uid");
    refused("a:-1:1::/h:/s\n", 1, "bad uid");
    refused("a:4294967296:1::/h:/s\n", 1, "bad uid");
    refused("a:1:1::h:/s\n", 1, "bad home");
    refused("a:1:1::/h:s\n", 1, "bad shell");
    refused("a:1:1:tab\there:/h:/s\n", 1, "bad full name");
    assert_eq!(
        parse_group("admin:10:test,Bad\n"),
        Err(Line {
            line: 1,
            why: "bad member"
        })
    );
    assert_eq!(
        parse_group("admin:10:test,test\n"),
        Err(Line {
            line: 1,
            why: "duplicate member"
        })
    );
    assert_eq!(
        parse_hashes("test:argon2\n"),
        Err(Line {
            line: 1,
            why: "bad hash"
        })
    );
}

#[test]
fn duplicate_uid_rejected() {
    let text = std::format!("{PASSWD}\n# again\nother:1000:1000::/h:/s\n");
    assert_eq!(
        parse_passwd(&text),
        Err(Line {
            line: 6,
            why: "duplicate uid"
        })
    );
    let text = std::format!("{PASSWD}test:1005:1005::/h:/s\n");
    assert_eq!(
        parse_passwd(&text),
        Err(Line {
            line: 4,
            why: "duplicate user name"
        })
    );
    assert_eq!(
        parse_group("a:1:\nb:1:\n"),
        Err(Line {
            line: 2,
            why: "duplicate gid"
        })
    );
    assert_eq!(
        parse_hashes("a:\na:\n"),
        Err(Line {
            line: 2,
            why: "duplicate user name"
        })
    );
}

/// A hash keeps its costs (spec §16.2): one made with t = 3 still verifies, with t = 3, while
/// new hashes are made with [`PARAMS`] (t = 6: rulings K12, T2-I2).
#[test]
fn phc_keeps_params() {
    let salt = [7u8; SALT_LEN];
    let old = hash_with(Cost { t: 3, ..CHEAP }, b"secret", &salt).unwrap();
    assert!(old.starts_with("$argon2id$v=19$m=64,t=3,p=1$"), "{old}");
    assert_eq!(cost_of(&old), Some(Cost { t: 3, ..CHEAP }));
    assert!(verify(&old, b"secret"));
    assert!(!verify(&old, b"Secret"));
    assert!(!verify(&old, b""));
    let new = hash(b"secret", &salt).unwrap();
    assert_eq!(cost_of(&new), Some(PARAMS));
    assert!(new.starts_with("$argon2id$v=19$m=19456,t=6,p=1$"), "{new}");
    assert!(verify(&new, b"secret"));
    // Different salts, different hashes.
    let other = hash_with(CHEAP, b"secret", &[8u8; SALT_LEN]).unwrap();
    assert_ne!(other, hash_with(CHEAP, b"secret", &salt).unwrap());
}

/// The floor (ruling K12): never below OWASP's minimum for Argon2id.
#[test]
fn params_never_below_the_floor() {
    let p = core::hint::black_box(PARAMS);
    assert!(p.m_kib >= 19_456 && p.t >= 2 && p.p == 1);
    assert!(p.m_kib <= M_KIB_MAX && p.t <= T_MAX);
    // And what `accountd` accepts from a stored hash.
    assert_eq!(cost_of(&dummy_hash()), Some(p));
}

/// `verify` refuses what `accountd` must not run: other algorithms, costs past the bounds,
/// garbage, an over-long password.
#[test]
fn verify_refuses_what_it_must_not_run() {
    let salt = [1u8; SALT_LEN];
    let big = hash_with(
        Cost {
            m_kib: M_KIB_MAX + 8,
            ..CHEAP
        },
        b"x",
        &salt,
    );
    // Made (on the host), but refused.
    let big = big.unwrap();
    assert_eq!(cost_of(&big), None);
    assert!(!verify(&big, b"x"));
    let slow = hash_with(
        Cost {
            t: T_MAX + 1,
            ..CHEAP
        },
        b"x",
        &salt,
    )
    .unwrap();
    assert!(!verify(&slow, b"x"));
    let lanes = hash_with(Cost { p: 2, ..CHEAP }, b"x", &salt).unwrap();
    assert!(!verify(&lanes, b"x"));
    let ok = hash_with(CHEAP, b"x", &salt).unwrap();
    assert!(verify(&ok, b"x"));
    for phc in [
        "",
        "$",
        "garbage",
        &ok.replace("argon2id", "argon2i"),
        &ok.replace("v=19", "v=16"),
        &ok[..ok.rfind('$').unwrap()],
    ] {
        assert!(!verify(phc, b"x"), "{phc:?}");
    }
    let long = vec![b'x'; PASSWORD_MAX + 1];
    assert!(!verify(&ok, &long));
    assert_eq!(hash_with(CHEAP, &long, &salt), Err(HashError::TooLong));
    // Any bytes are a password.
    let odd = [0u8, 0xFF, b':', b'\n'];
    let h = hash_with(CHEAP, &odd, &salt).unwrap();
    assert!(verify(&h, &odd));
}

/// A name with no account, and root's empty hash, verify the dummy hash and are a no, even if
/// the verifier said yes: the same path and time as a wrong password.
#[test]
fn unknown_name_takes_same_path() {
    let dummy = dummy_hash();
    assert_eq!(cost_of(&dummy), Some(PARAMS), "{dummy}");
    for stored in [None, Some("")] {
        let mut seen = Vec::new();
        let ok = check_password(stored, b"pw", |phc, pw| {
            seen.push((phc.to_string(), pw.to_vec()));
            true
        });
        assert!(!ok);
        assert_eq!(seen, [(dummy.clone(), b"pw".to_vec())]);
    }
    let mut seen = Vec::new();
    let ok = check_password(Some("$real"), b"pw", |phc, _| {
        seen.push(phc.to_string());
        true
    });
    assert!(ok);
    assert_eq!(seen, ["$real"]);
    // The real dummy verifies nothing.
    assert!(!verify(&dummy, b""));
}

/// The test binary's allocator: the system's, counting on each thread the allocations of a
/// mebibyte or more (an Argon2 run's working memory is 19 MiB).
struct Counting;

std::thread_local! {
    static BIG: Cell<usize> = const { Cell::new(0) };
}

const BIG_BYTES: usize = 1 << 20;

// SAFETY: every call is passed on to `System` unchanged; only a thread-local count (a `Cell`
// with a constant initialiser, which neither allocates nor has a destructor) is kept.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() >= BIG_BYTES {
            let _ = BIG.try_with(|n| n.set(n.get() + 1));
        }
        // SAFETY: the caller's contract for `alloc` is `System::alloc`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if layout.size() >= BIG_BYTES {
            let _ = BIG.try_with(|n| n.set(n.get() + 1));
        }
        // SAFETY: as for `alloc`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System` through this allocator, with `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if new_size >= BIG_BYTES {
            let _ = BIG.try_with(|n| n.set(n.get() + 1));
        }
        // SAFETY: as for `dealloc`, and `new_size` is the caller's, per `realloc`'s contract.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn big_allocations() -> usize {
    BIG.with(Cell::get)
}

/// Review I1 (ruling T2-I1): `accountd`'s checks and new hashes run in the one working memory
/// it made at start ([`Memory`]), so a check never allocates Argon2's 19 MiB, and so cannot
/// abort `accountd` when memory is short. Making the memory is the one big allocation, and it
/// is fallible: too much is `None`, not an abort.
#[test]
fn checks_reuse_one_working_memory() {
    let start = big_allocations();
    let mut memory = Memory::new(PARAMS.m_kib).expect("19 MiB on the host");
    assert_eq!(big_allocations(), start + 1, "the memory itself");
    let salt = [5u8; SALT_LEN];
    let before = big_allocations();
    let phc = memory.hash(b"pw", &salt).unwrap();
    assert!(memory.verify(&phc, b"pw"));
    assert!(!memory.verify(&phc, b"wrong"));
    assert!(!check_password(None, b"pw", |p, pw| memory.verify(p, pw)));
    assert!(check_password(Some(&phc), b"pw", |p, pw| memory.verify(p, pw)));
    assert_eq!(
        big_allocations(),
        before,
        "no check or hash allocated its own memory"
    );
    // The same string `argon2`'s own hasher makes, and its own verifier accepts it.
    use argon2::password_hash::{PasswordHasher, PasswordVerifier};
    let params = argon2::Params::new(PARAMS.m_kib, PARAMS.t, PARAMS.p, None).unwrap();
    let reference =
        argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let salt_string = argon2::password_hash::SaltString::encode_b64(&salt).unwrap();
    let theirs = reference.hash_password(b"pw", &salt_string).unwrap();
    assert_eq!(phc, theirs.to_string());
    let parsed = argon2::password_hash::PasswordHash::new(&phc).unwrap();
    assert!(reference.verify_password(b"pw", &parsed).is_ok());
    assert_eq!(phc, hash(b"pw", &salt).unwrap());
    assert!(verify(&phc, b"pw"));
    // A hash that needs more than the memory holds is a no, not an allocation.
    let big = hash_with(
        Cost {
            m_kib: PARAMS.m_kib + 8,
            ..PARAMS
        },
        b"pw",
        &salt,
    )
    .unwrap();
    let before = big_allocations();
    assert!(!memory.verify(&big, b"pw"));
    assert_eq!(
        memory.hash_with(
            Cost {
                m_kib: PARAMS.m_kib + 8,
                ..PARAMS
            },
            b"pw",
            &salt
        ),
        Err(HashError::Cost)
    );
    assert_eq!(big_allocations(), before);
}

fn accounts() -> Accounts {
    let salt = [3u8; SALT_LEN];
    let phc = hash_with(CHEAP, b"pw", &salt).unwrap();
    let hashes = std::format!("root:\ntest:{phc}\n");
    Accounts::load(PASSWD, GROUP, &hashes).unwrap()
}

#[test]
fn accounts_answer_queries() {
    let a = accounts();
    assert_eq!(a.user_by_name("test").unwrap().uid, 1000);
    assert_eq!(a.user_by_uid(1001).unwrap().name, "guest");
    assert!(a.user_by_name("nobody").is_none());
    assert_eq!(a.groups_of(1000), Some(vec![1000, 10]));
    assert_eq!(a.groups_of(1001), Some(vec![1001]));
    assert_eq!(a.groups_of(0), Some(vec![0]));
    assert_eq!(a.groups_of(7), None);
    assert_eq!(a.group_by_name("admin").unwrap().gid, 10);
    assert_eq!(a.group_by_gid(10).unwrap().members, ["test"]);
    // Root's empty hash and guest's missing one: no hash.
    assert_eq!(a.hash_of("root"), None);
    assert_eq!(a.hash_of("guest"), None);
    assert!(a.hash_of("test").is_some());
    // A hash for no user is refused, with its line.
    let err = Accounts::load(PASSWD, GROUP, "root:\n# x\nghost:$a\n").unwrap_err();
    assert_eq!(err.file, "hashes");
    assert_eq!(err.line.line, 3);
    let err = Accounts::load("Bad:1:1::/h:/s\n", GROUP, "").unwrap_err();
    assert_eq!(err.file, "passwd");
}

#[test]
fn accounts_change() {
    let mut a = accounts();
    assert_eq!(a.add_user(user("test", 2000, 2000)), Err(Refused::Exists));
    assert_eq!(a.add_user(user("new", 1000, 2000)), Err(Refused::Exists));
    assert_eq!(a.add_user(user("Bad", 2000, 2000)), Err(Refused::Invalid));
    a.add_user(user("new", 2000, 2000)).unwrap();
    assert_eq!(a.group_by_gid(2000).unwrap().name, "new");
    assert_eq!(a.hash_of("new"), None, "no password yet");
    a.set_groups("new", &["admin"]).unwrap();
    assert_eq!(a.groups_of(2000), Some(vec![2000, 10]));
    assert_eq!(a.set_groups("new", &["nope"]), Err(Refused::NotFound));
    assert_eq!(
        a.set_groups("new", &["admin", "admin"]),
        Err(Refused::Invalid)
    );
    a.set_groups("new", &[]).unwrap();
    assert_eq!(a.groups_of(2000), Some(vec![2000]));
    a.set_hash("new", "$argon2id$x".to_string()).unwrap();
    assert!(a.hash_of("new").is_some());
    assert_eq!(
        a.set_hash("ghost", "$x".to_string()),
        Err(Refused::NotFound)
    );
    assert_eq!(a.set_hash("new", String::new()), Err(Refused::Invalid));
    a.set_groups("new", &["admin"]).unwrap();
    a.remove_user("new").unwrap();
    assert!(a.user_by_name("new").is_none());
    assert_eq!(a.hash_of("new"), None);
    assert_eq!(a.group_by_name("admin").unwrap().members, ["test"]);
    assert_eq!(a.remove_user("new"), Err(Refused::NotFound));
}

/// The protocol's field limits are the files'.
#[test]
fn limits_agree_with_the_protocol() {
    use sumi_proto::accounts as proto;
    assert_eq!(proto::NAME_LEN_MAX, files::NAME_LEN_MAX);
    assert_eq!(proto::FULL_NAME_MAX, files::FULL_NAME_MAX);
    assert_eq!(proto::PATH_LEN_MAX, files::PATH_LEN_MAX);
    assert_eq!(proto::PASSWORD_MAX, PASSWORD_MAX);
    assert_eq!(proto::MEMBERS_MAX, files::MEMBERS_MAX);
}

#[test]
fn limiter_free_then_doubling() {
    let mut l = Limiter::new();
    let mut now = 100 * SECOND;
    // Three free failures: each next check may start at once.
    for _ in 0..3 {
        assert_eq!(l.check("test", now), Decision::Go);
        l.done("test", false, now);
    }
    assert_eq!(l.failures("test"), 3);
    // Then 1, 2, 4, 8, 16, 30, 30 s after each failure.
    for delay in [1, 2, 4, 8, 16, 30, 30] {
        assert_eq!(l.check("test", now), Decision::Go);
        l.done("test", false, now);
        let at = now + delay * SECOND;
        assert_eq!(l.check("test", at - 1), Decision::WaitUntil(at));
        // That request waits until the delay is over, then goes.
        assert_eq!(l.ready("test", at - 1), Decision::WaitUntil(at));
        assert_eq!(l.ready("test", at), Decision::Go);
        l.abandon("test");
        now = at;
    }
    assert_eq!(limit::delay_after(3), 0);
    assert_eq!(limit::delay_after(4), SECOND);
    assert_eq!(limit::delay_after(u32::MAX), 30 * SECOND);
}

#[test]
fn limiter_success_resets() {
    let mut l = Limiter::new();
    for i in 0..5 {
        let at = SECOND + i * 60 * SECOND;
        assert_eq!(l.check("test", at), Decision::Go);
        l.done("test", false, at);
    }
    let now = SECOND + 4 * 60 * SECOND;
    // Two seconds' delay now.
    assert_eq!(l.check("test", now), Decision::WaitUntil(now + 2 * SECOND));
    assert_eq!(l.ready("test", now + 2 * SECOND), Decision::Go);
    l.done("test", true, now + 2 * SECOND);
    assert_eq!(l.failures("test"), 0);
    assert_eq!(l.names(), 0, "an idle name is forgotten");
    assert_eq!(l.check("test", now + 2 * SECOND), Decision::Go);
}

/// Review Focus 1: failures for `test` asked for on two connections share one count and one
/// queue, and one check at a time; another name is not held up.
#[test]
fn rate_limit_per_user_not_per_connection() {
    // A request: (connection, request number).
    let mut g: Gate<(u32, u32)> = Gate::new();
    let now = 10 * SECOND;
    // Connection 1 and 2 alternate, each failure finishing before the next.
    for i in 0..4 {
        let conn = 1 + i % 2;
        assert_eq!(g.submit("test", (conn, i), now), Submitted::Go((conn, i)));
        g.done("test", false, now);
    }
    assert_eq!(g.limiter().failures("test"), 4);
    // The fifth, from connection 2, waits a second like one from connection 1 would.
    assert_eq!(g.submit("test", (2, 4), now), Submitted::Queued);
    assert_eq!(g.submit("test", (1, 5), now), Submitted::Queued);
    assert_eq!(g.next_wake(), Some(now + SECOND));
    assert!(g.due(now + SECOND - 1).is_empty());
    // Another name is not held up.
    assert_eq!(g.submit("guest", (3, 0), now), Submitted::Go((3, 0)));
    // One at a time: only the oldest goes when the delay is over.
    assert_eq!(g.due(now + SECOND), vec![("test".to_string(), (2, 4))]);
    assert!(
        g.due(now + SECOND).is_empty(),
        "one check of a name at a time"
    );
    assert_eq!(g.next_wake(), None, "the next waits for the running check");
    g.done("test", false, now + SECOND);
    // The fifth failure: two seconds.
    assert_eq!(g.next_wake(), Some(now + 3 * SECOND));
    assert_eq!(g.due(now + 3 * SECOND), vec![("test".to_string(), (1, 5))]);
    // A connection that goes away takes its waiting requests with it.
    assert_eq!(g.submit("test", (1, 6), now), Submitted::Queued);
    assert_eq!(g.submit("test", (2, 7), now), Submitted::Queued);
    assert_eq!(g.remove_where(|&(conn, _)| conn == 1), vec![(1, 6)]);
    assert_eq!(g.waiting(), 1);
}

#[test]
fn limiter_busy_past_16() {
    let mut g: Gate<u32> = Gate::new();
    let now = SECOND;
    assert_eq!(g.submit("test", 0, now), Submitted::Go(0));
    for i in 1..=limit::WAITING_MAX {
        assert_eq!(g.submit("test", i, now), Submitted::Queued);
    }
    assert_eq!(g.submit("test", 99, now), Submitted::Busy(99));
    // Other names are not refused.
    assert_eq!(g.submit("guest", 0, now), Submitted::Go(0));
    // As they are handed out, there is room again.
    g.done("test", true, now);
    assert_eq!(g.due(now), vec![("test".to_string(), 1)]);
    assert_eq!(g.submit("test", 100, now), Submitted::Queued);
    assert_eq!(g.submit("test", 101, now), Submitted::Busy(101));
}

/// K13: a change of one's own password checks the old one through the same limiter, so it
/// shares the count with verifications of that name (`accountd` passes both through one
/// `Gate` by name).
#[test]
fn change_own_shares_the_limit() {
    #[derive(Debug, PartialEq, Eq)]
    enum Req {
        Verify,
        ChangeOwn,
    }
    let mut g: Gate<Req> = Gate::new();
    let now = SECOND;
    for _ in 0..4 {
        assert_eq!(
            g.submit("test", Req::ChangeOwn, now),
            Submitted::Go(Req::ChangeOwn)
        );
        g.done("test", false, now);
    }
    assert_eq!(g.submit("test", Req::Verify, now), Submitted::Queued);
    assert_eq!(g.next_wake(), Some(now + SECOND));
}

/// What `accountd` answers for each refusal (ruling K5): a duplicate is `EXISTS`, a full table
/// `NO_SPACE`, a field that breaks the rules `Invalid`, no such user `NOT_FOUND`.
#[test]
fn refused_statuses() {
    use sumi_abi::Error;
    use sumi_proto::{EXISTS, NO_SPACE, NOT_FOUND, from_error};
    assert_eq!(Refused::NotFound.status(), NOT_FOUND);
    assert_eq!(Refused::Exists.status(), EXISTS);
    assert_eq!(Refused::Invalid.status(), from_error(Error::Invalid));
    assert_eq!(Refused::Full.status(), NO_SPACE);
}

/// Final fix wave (task 2 review M1): `Debug` of the accounts never shows a hash.
#[test]
fn debug_hides_the_hashes() {
    let a = accounts();
    let phc = a.hash_of("test").unwrap().to_string();
    let shown = std::format!("{a:?}");
    assert!(shown.contains("test"), "{shown}");
    assert!(!shown.contains(&phc), "{shown}");
    assert!(!shown.contains("argon2id"), "{shown}");
}

/// Task 2 review M4: the rate limit's key is the account's own name for a known account (a
/// `VERIFY` of its name, a `CHANGE_OWN` of the stamp's uid's user) and one shared key for
/// every name that is no account's.
#[test]
fn limit_keys_are_per_account() {
    let a = accounts();
    assert_eq!(limit_key(a.user_by_name("test")), "test");
    assert_eq!(limit_key(a.user_by_uid(1001)), "guest");
    assert_eq!(limit_key(a.user_by_name("nobody")), UNKNOWN_KEY);
    assert_eq!(limit_key(a.user_by_name("sumi-test-password")), UNKNOWN_KEY);
    assert_eq!(limit_key(a.user_by_uid(7)), UNKNOWN_KEY);
}

/// Task 2 review M8: one rule for a new password everywhere: not empty, at most
/// `PASSWORD_MAX`.
#[test]
fn new_passwords_are_not_empty() {
    assert!(!new_password_ok(b""));
    assert!(new_password_ok(b"x"));
    assert!(new_password_ok(&[b'a'; PASSWORD_MAX]));
    assert!(!new_password_ok(&[b'a'; PASSWORD_MAX + 1]));
}

/// Final review I1: `accountd`'s reserve holds its whole start, Argon2's working memory
/// included.
#[test]
fn accountd_reserve_holds_its_start() {
    assert_eq!(u64::from(PARAMS.m_kib) / 4, 4864);
    assert_eq!(ACCOUNTD_START_FRAMES, 4864 + 2048);
    assert_eq!(ACCOUNTD_RESERVE_FRAMES, ACCOUNTD_START_FRAMES);
}

/// Final review M5: `ramfsd` makes a home for `root` and for every person (uid 1000 and up)
/// of `etc/passwd`, however far apart their uids are; system accounts get none.
#[test]
fn homes_for_root_and_every_person() {
    let passwd = "root:0:0:root:/home/root:/boot/bin/fude\n\
                  daemon:5:5::/:/boot/bin/fude\n\
                  test:1000:1000::/home/test:/boot/bin/fude\n\
                  far:60000:60000::/home/far:/boot/bin/fude\n\
                  late:999:999::/home/late:/boot/bin/fude\n";
    let users = parse_passwd(passwd).unwrap();
    let names: Vec<&str> = files::with_homes(&users).map(|u| u.name.as_str()).collect();
    assert_eq!(names, ["root", "test", "far"]);
}

/// What [`read_password_line`] reads from `input`, then from the rest of it.
fn password_lines(input: &[u8]) -> Vec<Result<Vec<u8>, &'static str>> {
    let mut bytes = input.iter().map(|&b| Ok::<u8, ()>(b));
    let mut out = Vec::new();
    loop {
        match read_password_line(&mut bytes) {
            Ok(PasswordLine::Line(line)) => {
                // The buffer is the one made up front, never grown (final re-review N5).
                assert_eq!(line.capacity(), PASSWORD_MAX + 2);
                out.push(Ok(line.to_vec()));
            }
            Ok(PasswordLine::TooLong) => out.push(Err("too long")),
            Ok(PasswordLine::End) => return out,
            Err(()) => unreachable!(),
        }
    }
}

/// Final re-review N5: `passwd` reads a password into one buffer of [`PASSWORD_MAX`] + 2
/// bytes that never grows (a grown buffer frees its earlier copy unzeroed). A longer line is
/// read to its end and refused; the next line is read as usual.
#[test]
fn password_line_is_bounded() {
    assert_eq!(password_lines(b""), []);
    assert_eq!(password_lines(b"secret\n"), [Ok(b"secret".to_vec())]);
    assert_eq!(password_lines(b"secret\r\n"), [Ok(b"secret".to_vec())]);
    // The last line needs no line break; an empty line is a line.
    assert_eq!(
        password_lines(b"\nlast"),
        [Ok(Vec::new()), Ok(b"last".to_vec())]
    );
    let mut longest = vec![b'a'; PASSWORD_MAX];
    longest.extend_from_slice(b"\r\n");
    assert_eq!(password_lines(&longest), [Ok(vec![b'a'; PASSWORD_MAX])]);
    let mut over = vec![b'a'; PASSWORD_MAX + 1];
    over.extend_from_slice(b"\nnext\n");
    assert_eq!(
        password_lines(&over),
        [Err("too long"), Ok(b"next".to_vec())]
    );
    let mut far_over = vec![b'b'; 10_000];
    far_over.extend_from_slice(b"\r\nnext");
    assert_eq!(
        password_lines(&far_over),
        [Err("too long"), Ok(b"next".to_vec())]
    );
    // Too long at the end of the input, with no line break.
    assert_eq!(password_lines(&[b'c'; PASSWORD_MAX + 2]), [Err("too long")]);
    // A read error is passed on.
    let mut failing = [Ok(b'x'), Err(7)].into_iter();
    assert!(matches!(read_password_line(&mut failing), Err(7)));
}
