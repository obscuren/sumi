//! Synthetic account records. No host accounts, filesystem or login service.

use super::*;
use sumi_accounts::{
    Cost, FIRST_PERSON, PASSWORD_MAX, PICK, SALT_LEN, UNKNOWN_KEY, hash_with, limit,
};

const SHIPPED: &str = include_str!("../../../../user/conf/policy.conf");

/// A small test cost keeps the repeated real verifier checks inexpensive.
/// The unknown-name case still uses the normal dummy hash and parameters.
fn test_hash(password: &[u8]) -> String {
    let cost = Cost {
        m_kib: 64,
        t: 1,
        p: 1,
    };
    hash_with(cost, password, &[4; SALT_LEN]).unwrap()
}

fn admin(password: &[u8]) -> Accounts {
    Accounts::first_admin("sam", "Sam", test_hash(password)).unwrap()
}

/// Supply a fresh input buffer for every request. It must be wiped even
/// when admission, verification or the scope check fails.
fn prove(
    worker: &mut Worker,
    snapshot: &Snapshot,
    name: &str,
    password: &[u8],
    scope: Scope<'_>,
    now: u64,
) -> Option<u32> {
    let mut bytes = password.to_vec();
    let result = worker.prove_password(
        snapshot,
        Attempt::new(name, &mut bytes),
        scope,
        || now,
        |_| true,
    );
    assert!(bytes.iter().all(|&b| b == 0));
    result
}

#[test]
fn a_damaged_record_never_supplies_a_partial_view() {
    let record = admin(&[11]).record();
    assert!(Snapshot::load(&record).is_some());
    assert!(Snapshot::load(&Record::default()).is_none());
    for corrupt in [
        |r: &mut Record| r.passwd.push_str("incomplete\n"),
        |r: &mut Record| r.group.push_str("admin:10:sam\n"),
        |r: &mut Record| r.group.clear(),
        |r: &mut Record| r.hashes.push_str("missing:\n"),
        |r: &mut Record| r.retired.push_str("1\n1\n"),
    ] {
        let mut damaged = record.clone();
        corrupt(&mut damaged);
        assert!(Snapshot::load(&damaged).is_none());
    }
}

#[test]
fn recovery_bounds_membership_expansion() {
    // The ordinary parser tolerates names with no account, so its
    // per-user limit cannot bound how many strings it allocates.
    let mut record = admin(&[11]).record();
    let names = (0..64)
        .map(|i| format!("u{i}"))
        .collect::<Vec<_>>()
        .join(",");
    record.group = format!("#ignored:2000:{names}\n\nroot:0:\nsam:1000:\n");
    for i in 0..files::MEMBERSHIPS_MAX / 64 {
        record
            .group
            .push_str(&format!("g{i}:{}:{names}\n", i + 2000));
    }
    // Empty groups and comment text do not consume the last slot.
    assert!(files::recovery_memberships_fit(&record.group));
    record.group.push_str("admin:10:sam\n");
    assert!(!files::recovery_memberships_fit(&record.group));
    let bytes =
        record.passwd.len() + record.group.len() + record.hashes.len() + record.retired.len();
    assert!(bytes as u64 <= files::RECORD_BYTES_MAX);
    assert!(Snapshot::load(&record).is_none());
}

#[test]
fn the_boot_policy_resolves_names_in_the_current_private_record() {
    let mut accounts = admin(&[11]);
    let first = Snapshot::load(&accounts.record()).unwrap();
    let mut worker = Worker::new().unwrap();
    let mut verify =
        |view: &Snapshot, password, scope| prove(&mut worker, view, "sam", &[password], scope, 2);
    // Passwordless and remembered online approvals never waive a check.
    for policy in [SHIPPED, "kura.maintenance user=sam password=no remember=5m"] {
        assert_eq!(
            verify(&first, 11, Scope::System(policy)),
            Some(FIRST_PERSON)
        );
        assert_eq!(verify(&first, 12, Scope::System(policy)), None);
    }
    for bad in [
        "",
        "invalid line",
        "kura.maintenance group=missing",
        "accounts.add group=admin",
    ] {
        assert_eq!(verify(&first, 11, Scope::System(bad)), None);
    }
    accounts.set_groups("sam", &[]).unwrap();
    let member = Snapshot::load(&accounts.record()).unwrap();
    assert_eq!(verify(&member, 11, Scope::System(SHIPPED)), None);
    for snapshot in [&first, &member] {
        assert_eq!(
            verify(snapshot, 11, Scope::Owner(FIRST_PERSON)),
            Some(FIRST_PERSON)
        );
        assert_eq!(verify(snapshot, 11, Scope::Owner(FIRST_PERSON + 1)), None);
    }
}

#[test]
fn owner_proof_requires_the_accounts_own_canonical_home() {
    let mut record = admin(&[11]).record();
    record.passwd = record.passwd.replace("/home/sam", "/home/pat");
    let snapshot = Snapshot::load(&record).unwrap();
    let mut worker = Worker::new().unwrap();
    assert_eq!(
        prove(
            &mut worker,
            &snapshot,
            "sam",
            &[11],
            Scope::Owner(FIRST_PERSON),
            1
        ),
        None
    );

    let mut record = admin(&[11]).record();
    record.passwd = record.passwd.replace("/home/root", "/home/sam");
    let snapshot = Snapshot::load(&record).unwrap();
    assert_eq!(
        prove(
            &mut worker,
            &snapshot,
            "sam",
            &[11],
            snapshot.owner_scope("sam"),
            1
        ),
        None
    );
}

#[test]
fn the_owner_request_names_the_exact_person_even_when_an_administrator_signs_in() {
    let mut accounts = admin(&[11]);
    let mut other = accounts.user_by_name("sam").unwrap().clone();
    other.name = "lee".into();
    other.home = "/home/lee".into();
    other.uid = PICK;
    other.gid = PICK;
    let uid = accounts.add_user(other).unwrap().uid;
    accounts.set_hash("lee", test_hash(&[12])).unwrap();
    let snapshot = Snapshot::load(&accounts.record()).unwrap();
    let mut worker = Worker::new().unwrap();
    for (login, password, selected, expected) in [
        ("sam", 11, "lee", None),
        ("lee", 12, "sam", None),
        ("sam", 11, "missing", None),
        ("sam", 11, "sam", Some(FIRST_PERSON)),
        ("lee", 12, "lee", Some(uid)),
    ] {
        assert_eq!(
            prove(
                &mut worker,
                &snapshot,
                login,
                &[password],
                snapshot.owner_scope(selected),
                1
            ),
            expected
        );
    }
}

#[test]
fn existing_imported_administrators_can_have_ids_above_the_allocation_range() {
    let mut record = admin(&[11]).record();
    record.passwd = record.passwd.replace("sam:1000:", "sam:70000:");
    let snapshot = Snapshot::load(&record).unwrap();
    let mut worker = Worker::new().unwrap();
    assert_eq!(
        prove(
            &mut worker,
            &snapshot,
            "sam",
            &[11],
            Scope::System(SHIPPED),
            1
        ),
        Some(70_000)
    );
}

#[test]
fn even_an_explicit_policy_and_a_matching_password_cannot_authorize_system_accounts() {
    let mut accounts = admin(&[11]);
    accounts.set_hash("root", test_hash(&[9])).unwrap();
    let snapshot = Snapshot::load(&accounts.record()).unwrap();
    let mut worker = Worker::new().unwrap();
    for scope in [Scope::System("kura.maintenance user=root"), Scope::Owner(0)] {
        assert_eq!(prove(&mut worker, &snapshot, "root", &[9], scope, 1), None);
    }
}

#[test]
fn a_changed_password_and_a_recreated_name_do_not_restore_old_access() {
    let mut accounts = admin(&[11]);
    let mut worker = Worker::new().unwrap();
    let mut verify = |accounts: &Accounts, password, scope| {
        let view = Snapshot::load(&accounts.record()).unwrap();
        prove(&mut worker, &view, "sam", &[password], scope, 1)
    };

    assert_eq!(
        verify(&accounts, 11, Scope::System(SHIPPED)),
        Some(FIRST_PERSON)
    );
    accounts.set_hash("sam", test_hash(&[12])).unwrap();
    assert_eq!(verify(&accounts, 11, Scope::System(SHIPPED)), None);
    assert_eq!(
        verify(&accounts, 12, Scope::System(SHIPPED)),
        Some(FIRST_PERSON)
    );

    let mut replacement = accounts.user_by_name("sam").unwrap().clone();
    let old_uid = replacement.uid;
    accounts.remove_user("sam").unwrap();
    replacement.uid = PICK;
    replacement.gid = PICK;
    let new_uid = accounts.add_user(replacement).unwrap().uid;
    assert_ne!(old_uid, new_uid);
    accounts.set_hash("sam", test_hash(&[13])).unwrap();
    assert_eq!(verify(&accounts, 12, Scope::Owner(new_uid)), None);
    assert_eq!(verify(&accounts, 13, Scope::System(SHIPPED)), None);
    assert_eq!(verify(&accounts, 13, Scope::Owner(old_uid)), None);
    assert_eq!(verify(&accounts, 13, Scope::Owner(new_uid)), Some(new_uid));
}

#[test]
fn password_bounds_count_bytes_and_bad_requests_leave_no_secret() {
    let mut worker = Worker::new().unwrap();
    for n in [1, PASSWORD_MAX] {
        let bytes = vec![0x81; n];
        let snapshot = Snapshot::load(&admin(&bytes).record()).unwrap();
        assert_eq!(
            prove(
                &mut worker,
                &snapshot,
                "sam",
                &bytes,
                Scope::System(SHIPPED),
                1
            ),
            Some(FIRST_PERSON)
        );
    }
    let mut proof = [77; 7];
    drop(Attempt::new("sam", &mut proof));
    assert_eq!(proof, [0; 7]);
    let snapshot = Snapshot::load(&admin(&[77]).record()).unwrap();
    let too_long = "x".repeat(files::NAME_LEN_MAX + 1);
    for (name, n) in [
        (too_long.as_str(), 1),
        ("sam", 0),
        ("sam", PASSWORD_MAX + 1),
    ] {
        assert_eq!(
            prove(
                &mut worker,
                &snapshot,
                name,
                &vec![77; n],
                Scope::System(SHIPPED),
                2
            ),
            None
        );
    }
    assert_eq!(worker.limiter.names(), 0);
}

#[test]
fn a_closed_or_expired_request_and_a_clock_regression_deny_a_valid_password() {
    let snapshot = Snapshot::load(&admin(&[77]).record()).unwrap();
    let mut worker = Worker::new().unwrap();
    for (start, end, expiry, connected) in [
        (2, 2, 2, true),  // expired before admission
        (3, 5, 5, true),  // expires during verification
        (5, 6, 9, false), // disconnected after admission
        (9, 8, 10, true), // time moved back during verification
        (8, 8, 10, true), // still behind the previous start
    ] {
        let mut ticks = [start, end].into_iter();
        let mut bytes = [77];
        let mut open = [true, connected].into_iter();
        assert_eq!(
            worker.prove_password(
                &snapshot,
                Attempt::new("sam", &mut bytes),
                Scope::System(SHIPPED),
                || ticks.next().unwrap(),
                |now| open.next().unwrap() && now < expiry,
            ),
            None
        );
        assert_eq!(bytes, [0]);
    }
    assert_eq!(worker.limiter.names(), 0);
}

#[test]
fn sessions_share_limits_and_abandoned_delays_never_queue_secrets() {
    let record = admin(&[1]).record();
    let snapshot = Snapshot::load(&record).unwrap();
    let mut worker = Worker::new().unwrap();
    // Cancel *after* each check started. Even the last failed attempt
    // must count, and the delay starts when that attempt finishes.
    for i in 0..=limit::FREE_FAILURES {
        let mut bytes = [2];
        let mut live = [true, false].into_iter();
        let start = u64::from(i) * 2;
        let mut ticks = [start, start + 1].into_iter();
        assert_eq!(
            worker.prove_password(
                &snapshot,
                Attempt::new("sam", &mut bytes),
                Scope::System(SHIPPED),
                || ticks.next().unwrap(),
                |_| live.next().unwrap(),
            ),
            None
        );
        assert!(live.next().is_none());
        assert_eq!(bytes, [0]);
    }
    let failures = limit::FREE_FAILURES + 1;
    assert_eq!(worker.limiter.failures("sam"), failures);
    let retry = u64::from(limit::FREE_FAILURES) * 2 + 1 + limit::delay_after(failures);
    let reopened = Snapshot::load(&record).unwrap();
    let mut verify = |when| {
        prove(
            &mut worker,
            &reopened,
            "sam",
            &[1],
            Scope::Owner(FIRST_PERSON),
            when,
        )
    };
    for _ in 0..=limit::WAITING_MAX {
        assert_eq!(verify(retry - 1), None);
    }
    assert_eq!(verify(retry), Some(FIRST_PERSON));
    assert_eq!(worker.limiter.names(), 0);
    for name in ["absent", "bad!", "root"] {
        assert_eq!(
            prove(
                &mut worker,
                &reopened,
                name,
                &[1],
                Scope::System(SHIPPED),
                retry
            ),
            None
        );
    }
    assert_eq!(worker.limiter.failures(UNKNOWN_KEY), 2);
    assert_eq!(worker.limiter.failures("root"), 1);
    assert_eq!(worker.limiter.names(), 2);
}
