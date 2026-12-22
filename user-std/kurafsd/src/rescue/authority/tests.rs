//! Synthetic trusted facts. None of these fixtures represents credentials.

use super::*;

const OWNER: Owner = Owner {
    uid: 1000,
    home: [11; 16],
};
// The same account can authenticate for either purpose. Only its
// verdict for the requested purpose can authorize the operation.
const ADMIN: Principal = Principal::Administrator { uid: OWNER.uid };
const ACCOUNT: Principal = Principal::Account(OWNER);

const TARGET: RootId = RootId {
    commit: 41,
    digest: [3; 32],
};

fn request(action: Action) -> Request {
    Request {
        operation: 1,
        client: Client {
            session: 31,
            connection: 32,
            stamp: Stamp {
                pid: 33,
                app: 34,
                uid: RESCUE_UID,
                gid: RESCUE_GID,
                ..Stamp::default()
            },
        },
        source: Source {
            access: Access::Admitted,
            mount: 35,
            device: [1; 16],
            media_generation: 36,
            pool: [2; 16],
            installation: [4; 16],
            install_generation: 37,
            root: RootId {
                commit: 42,
                digest: [5; 32],
            },
        },
        action,
    }
}

fn approve(gate: &mut Authority, req: Request, proof: Principal) {
    let challenge = gate.begin(10, req).unwrap();
    assert!(gate.verified(11, challenge, Some((req, proof))));
}

#[test]
fn a_new_mount_has_no_verifier_or_pending_permission() {
    let mut gate = Authority::default();
    assert!(gate.begin(1, request(Action::ListRoots)).is_none());
    assert_eq!(gate.deadline(), None);
}

#[test]
fn consuming_the_approval_runs_only_one_internal_operation() {
    let req = request(Action::Preview(TARGET));
    let mut gate = Authority::connected();
    let mut calls = 0;
    for now in [9, 12, 13] {
        if now == 12 {
            approve(&mut gate, req, ADMIN);
        }
        let ran = gate.consume(now, req, Some(ADMIN), |_| calls += 1);
        assert_eq!(ran.is_some(), now == 12);
    }
    assert_eq!(calls, 1);
}

fn plan() -> Plan {
    Plan {
        selection: [21; 32],
        destination: [22; 32],
        target: [23; 32],
        media_generation: 4,
        options: Options::default(),
        attempt: [24; 16],
    }
}

fn allows(action: Action, who: Principal) -> bool {
    let mut gate = Authority::connected();
    let req = request(action);
    let challenge = gate.begin(10, req).unwrap();
    let accepted = gate.verified(11, challenge, Some((req, who)));
    let ran = gate.consume(12, req, Some(who), |actual| actual);
    assert_eq!(accepted, ran.is_some());
    ran == Some(action)
}

#[test]
fn an_administrator_and_an_owner_require_distinct_password_verdicts_even_for_the_same_uid() {
    for action in [
        Action::Inspect { revision: 0 },
        Action::Inspect { revision: 42 },
        Action::SourceChange([7; 32]),
        Action::ListRoots,
        Action::Preview(TARGET),
    ] {
        assert!(allows(action, ADMIN));
        assert!(!allows(action, ACCOUNT));
    }
    for action in [
        Action::Select(OWNER, [21; 32]),
        Action::Export(OWNER, plan()),
    ] {
        assert!(allows(action, ACCOUNT));
        assert!(!allows(action, ADMIN));
    }
}

#[test]
fn owner_selection_is_unresolved_until_the_private_verdict() {
    let req = request(Action::Choose([4; 32]));
    for rejected in [
        ADMIN,
        Principal::Account(Owner {
            home: [0; 16],
            ..OWNER
        }),
        Principal::Account(Owner { uid: 0, ..OWNER }),
    ] {
        let mut gate = Authority::connected();
        let challenge = gate.begin(10, req).unwrap();
        assert!(!gate.verified(11, challenge, Some((req, rejected))));
        assert!(gate.deadline().is_none());
    }
    let resolved = req.resolved(ACCOUNT).unwrap();
    assert!(matches!(resolved.action, Action::Select(OWNER, _)));
    let mut gate = Authority::connected();
    approve(&mut gate, req, ACCOUNT);
    assert!(gate.consume(12, req, Some(ACCOUNT), |_| ()).is_none());
    assert!(gate.consume(12, resolved, Some(ACCOUNT), |_| ()).is_none());

    let mut gate = Authority::connected();
    approve(&mut gate, req, ACCOUNT);
    assert!(gate.consume(12, resolved, Some(ACCOUNT), |_| ()).is_some());
    assert!(gate.consume(12, resolved, Some(ACCOUNT), |_| ()).is_none());
}

#[test]
fn private_scope_rejects_another_owner_or_a_replaced_home() {
    for other in [
        Owner { uid: 1001, ..OWNER },
        Owner {
            home: [13; 16],
            ..OWNER
        },
    ] {
        for action in [
            Action::Select(other, [21; 32]),
            Action::Export(other, plan()),
        ] {
            assert!(!allows(action, ACCOUNT));
        }
    }
}

#[test]
fn owner_proof_is_bound_to_the_exact_account_root_even_for_the_same_uid_and_home() {
    // The operator may have changed passwords or group membership.
    // A replacement history can reuse a commit number and home UUID.
    let before = request(Action::Export(OWNER, plan()));
    let mut after = before;
    after.source.root.digest[0] ^= 1;
    changed(before, after, ACCOUNT);
}

/// A changed fact must stop both verification and final dispatch. Restoring
/// the previous fact after refusal cannot revive the spent approval.
fn changed(before: Request, after: Request, who: Principal) {
    let mut gate = Authority::connected();
    let challenge = gate.begin(10, before).unwrap();
    assert!(!gate.verified(11, challenge, Some((after, who))));
    assert!(gate.deadline().is_none());

    let mut gate = Authority::connected();
    approve(&mut gate, before, who);
    assert!(gate.consume(12, after, Some(who), |_| ()).is_none());
    assert!(gate.consume(13, before, Some(who), |_| ()).is_none());
}

#[test]
fn existing_people_can_have_high_ids_but_system_accounts_cannot_act_as_people() {
    for uid in [70_000, u32::MAX] {
        assert!(allows(Action::ListRoots, Principal::Administrator { uid }));
    }
    for uid in [
        0,
        RESCUE_UID,
        sumi_accounts::FIRST_PERSON - 1,
        sumi_accounts::NOBODY,
    ] {
        let invalid = Owner { uid, ..OWNER };
        let mut gate = Authority::connected();
        let select = request(Action::Select(invalid, [1; 32]));
        assert!(gate.begin(1, select).is_none());
        assert!(!allows(Action::ListRoots, Principal::Administrator { uid }));
    }
}

#[test]
fn a_new_mount_root_or_caller_needs_new_proof() {
    let req = request(Action::Preview(TARGET));
    let variants: &[fn(&mut Request)] = &[
        |r| r.operation += 1,
        |r| r.client.connection += 1,
        |r| r.client.session += 1,
        |r| r.client.stamp.pid += 1,
        |r| r.client.stamp.app += 1,
        |r| r.client.stamp.uid += 1,
        |r| r.client.stamp.gid += 1,
        |r| r.client.stamp.ngroups += 1,
        |r| r.client.stamp.groups[0] += 1,
        |r| r.source.mount += 1,
        |r| r.source.install_generation += 1,
        |r| r.source.media_generation += 1,
        |r| r.source.device[0] += 1,
        |r| r.source.installation[0] += 1,
        |r| r.source.pool[0] += 1,
        |r| r.source.root.commit += 1,
        |r| r.source.root.digest[31] += 1,
        |r| r.source.access = Access::Stopped,
        |r| r.action = Action::ListRoots,
        |r| {
            r.action = Action::Preview(RootId {
                digest: [9; 32],
                ..TARGET
            })
        },
    ];
    for change in variants {
        let mut next = req;
        change(&mut next);
        changed(req, next, ADMIN);
    }
    changed(
        request(Action::Inspect { revision: 42 }),
        request(Action::Inspect { revision: 0 }),
        ADMIN,
    );
}

#[test]
fn any_export_change_invalidates_the_private_request() {
    let req = request(Action::Export(OWNER, plan()));
    let variants: &[fn(&mut Plan)] = &[
        |p| p.selection[0] += 1,
        |p| p.destination[0] += 1,
        |p| p.media_generation += 1,
        |p| p.target[0] += 1,
        |p| p.options.best_effort = true,
        |p| p.attempt[0] += 1,
    ];
    for change in variants {
        let mut next = plan();
        change(&mut next);
        changed(req, request(Action::Export(OWNER, next)), ACCOUNT);
    }
    changed(
        req,
        request(Action::Select(OWNER, plan().selection)),
        ACCOUNT,
    );
}

#[test]
fn refusal_or_loss_of_current_principal_spends_the_request() {
    let req = request(Action::Inspect { revision: 0 });
    let mut gate = Authority::connected();
    let challenge = gate.begin(10, req).unwrap();
    assert!(!gate.verified(11, challenge, None));
    assert!(gate.deadline().is_none());

    for who in [
        None,
        Some(ACCOUNT),
        Some(Principal::Administrator { uid: 1001 }),
    ] {
        let mut gate = Authority::connected();
        approve(&mut gate, req, ADMIN);
        assert!(gate.consume(12, req, who, |_| ()).is_none());
        assert!(gate.consume(13, req, Some(ADMIN), |_| ()).is_none());
    }
}

#[test]
fn admission_and_identity_require_positive_evidence() {
    let mut gate = Authority::connected();
    let mut req = request(Action::ListRoots);
    for access in Access::ALL {
        req.source.access = access;
        if access.no_read().is_some() {
            assert!(gate.begin(1, req).is_none());
        }
    }
    let invalid: &[fn(&mut Request)] = &[
        |r| r.operation = 0,
        |r| r.client.connection = 0,
        |r| r.client.session = 0,
        |r| r.client.stamp.pid = 0,
        |r| r.client.stamp.app = 0,
        |r| r.client.stamp.uid = 0,
        |r| r.client.stamp.gid = 0,
        |r| r.client.stamp.ngroups = 1,
        |r| r.client.stamp.groups[0] = 1,
        |r| r.source.mount = 0,
        |r| r.source.device = [0; 16],
        |r| r.source.installation = [0; 16],
        |r| r.source.pool = [0; 16],
        |r| r.source.install_generation = 0,
        |r| r.source.root.commit = 0,
        |r| r.source.root.digest = [0; 32],
        |r| r.action = Action::Preview(r.source.root),
        |r| {
            r.action = Action::Preview(RootId {
                commit: r.source.root.commit,
                ..TARGET
            })
        },
        |r| {
            r.action = Action::Preview(RootId {
                commit: 43,
                ..TARGET
            })
        },
        |r| r.action = Action::Inspect { revision: 43 },
        |r| {
            r.action = Action::Select(
                Owner {
                    home: [0; 16],
                    ..OWNER
                },
                [1; 32],
            )
        },
        |r| {
            r.action = Action::Export(
                OWNER,
                Plan {
                    target: [0; 32],
                    ..plan()
                },
            )
        },
    ];
    req.source.access = Access::ReadOnly;
    for change in invalid {
        let mut bad = req;
        change(&mut bad);
        assert!(gate.begin(1, bad).is_none());
    }
    // A real driver's generation can start at zero (sumi-blk).
    req.source.media_generation = 0;
    approve(&mut gate, req, ADMIN);
}

#[test]
fn one_hard_deadline_covers_verification_and_consumption_even_without_timer_delivery() {
    let req = request(Action::ListRoots);
    let end = 10 + TTL_NS;
    for now in [9, end, end + 1] {
        let mut gate = Authority::connected();
        let challenge = gate.begin(10, req).unwrap();
        assert_eq!(gate.deadline(), Some(end));
        assert!(!gate.verified(now, challenge, Some((req, ADMIN))));
        assert!(gate.deadline().is_none());
    }
    for now in [10, end - 1, end, end + 1] {
        let mut gate = Authority::connected();
        approve(&mut gate, req, ADMIN);
        assert_eq!(gate.deadline(), Some(end));
        assert_eq!(
            gate.consume(now, req, Some(ADMIN), |_| ()).is_some(),
            now == end - 1
        );
    }
    let mut gate = Authority::connected();
    assert!(gate.begin(u64::MAX - TTL_NS + 1, req).is_none());
    assert!(gate.begin(0, req).is_none());
}

#[test]
fn closing_the_session_or_connection_invalidates_both_states() {
    let req = request(Action::Inspect { revision: 42 });
    let stops: &[fn(&mut Authority, Request)] = &[
        |gate, req| gate.closed(req.client.connection),
        |gate, req| gate.session_ended(req.client.session),
        |gate, req| gate.cancel(req),
        |gate, _| gate.expire(10 + TTL_NS),
        |gate, _| gate.revoke(),
    ];
    for stop in stops {
        let mut gate = Authority::connected();
        let challenge = gate.begin(10, req).unwrap();
        stop(&mut gate, req);
        assert!(gate.deadline().is_none());
        assert!(!gate.verified(11, challenge, Some((req, ADMIN))));

        let mut gate = Authority::connected();
        approve(&mut gate, req, ADMIN);
        stop(&mut gate, req);
        assert!(gate.deadline().is_none());
        assert!(gate.consume(12, req, Some(ADMIN), |_| ()).is_none());
    }
}

#[test]
fn a_late_callback_cannot_approve_or_cancel_a_new_instance() {
    let req = request(Action::ListRoots);
    let mut old = Authority::connected();
    let late = old.begin(1, req).unwrap();
    old.revoke();
    assert!(
        old.begin(
            2,
            Request {
                operation: 2,
                ..req
            }
        )
        .is_none()
    );

    // A new server can see the same numeric identifiers after a reboot.
    let mut gate = Authority::connected();
    let current = gate.begin(3, req).unwrap();
    assert!(!gate.verified(4, late, Some((req, ADMIN))));
    assert!(gate.verified(5, current, Some((req, ADMIN))));
    assert!(gate.consume(6, req, Some(ADMIN), |_| ()).is_some());
}

#[test]
fn one_slot_rejects_reuse_and_never_extends_under_pressure() {
    let req = request(Action::ListRoots);
    let mut gate = Authority::connected();
    let late = gate.begin(1, req).unwrap();
    for operation in 2..1000 {
        assert!(
            gate.begin(operation, Request { operation, ..req })
                .is_none()
        );
    }
    assert_eq!(gate.deadline(), Some(1 + TTL_NS));
    gate.cancel(req);
    assert!(gate.begin(1000, req).is_none());
    let next = Request {
        operation: 1001,
        ..req
    };
    let current = gate.begin(1001, next).unwrap();
    gate.cancel(req);
    gate.closed(req.client.connection + 1);
    gate.session_ended(req.client.session + 1);
    assert!(!gate.verified(1002, late, Some((req, ADMIN))));
    assert!(gate.verified(1003, current, Some((next, ADMIN))));
    // A failed worker cannot be retried on the old approval.
    assert_eq!(
        gate.consume(1004, next, Some(ADMIN), |_| Err::<(), _>("I/O")),
        Some(Err("I/O"))
    );
    assert!(gate.consume(1005, next, Some(ADMIN), |_| ()).is_none());
}

#[test]
fn a_request_in_flight_cannot_be_consumed_before_its_reply() {
    let mut gate = Authority::connected();
    let req = request(Action::ListRoots);
    let challenge = gate.begin(10, req).unwrap();
    assert!(gate.consume(11, req, Some(ADMIN), |_| ()).is_none());
    assert!(!gate.verified(12, challenge, Some((req, ADMIN))));
    assert!(gate.consume(13, req, Some(ADMIN), |_| ()).is_none());
}

#[test]
fn a_source_change_needs_writable_admission_and_an_exact_second_proof() {
    let mut gate = Authority::connected();
    let mut req = request(Action::SourceChange([7; 32]));
    req.source.access = Access::ReadOnly;
    assert!(gate.begin(1, req).is_none());
    req.source.access = Access::Admitted;
    approve(&mut gate, req, ADMIN);
    let mut different = req;
    different.action = Action::SourceChange([8; 32]);
    assert!(gate.consume(12, different, Some(ADMIN), |_| ()).is_none());
    assert!(gate.consume(13, req, Some(ADMIN), |_| ()).is_none());
}
