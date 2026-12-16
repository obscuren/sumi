use super::*;
use Scope::*;
fn q() -> Check {
    let rights = Rights::from([Overlay, Geometry(None)]);
    Check {
        who: Subject {
            user: 6,
            installation: [1; 32],
            code: [2; 32],
        },
        manifest: [3; 32],
        instance: Instance {
            session: 33,
            serial: 4,
        },
        requested: rights.clone(),
        declared: rights.clone(),
        ceiling: rights,
        interactive: true,
    }
}
fn policy() -> Policy {
    Policy::new(6, 33, Some(Ledger::default()))
}
fn review(p: &mut Policy, c: &Check, t: u64) -> Review {
    let Response::Review(r) = p.check(c.clone(), t) else {
        panic!("expected a review")
    };
    r
}
fn decide(p: &mut Policy, c: &Check, choice: Choice) -> Response {
    let id = review(p, c, 1);
    p.answer(id, c, choice, 2, |_| true)
}
#[test]
fn own_windows_do_not_need_a_decision_or_a_store() {
    let mut p = Policy::new(6, 33, None);
    let mut c = q();
    c.requested.clear();
    assert_eq!(p.check(c, 0), Response::Allowed(Rights::new()));
    assert_eq!(p.check(q(), 1), Response::Storage)
}
#[test]
fn combined_review_and_once_are_instance_bound() {
    let mut p = policy();
    let mut c = q();
    let id = review(&mut p, &c, 0);
    assert_eq!(p.pending(id).unwrap().1, &c.requested);
    assert_eq!(p.check(c.clone(), 0), Response::Joined(id));
    assert_eq!(
        p.answer(id, &c, Choice::Once, 1, |_| panic!()),
        Response::Allowed(c.requested.clone())
    );
    assert_eq!(
        p.answer(id, &c, Choice::Once, 1, |_| panic!()),
        Response::Stale
    );
    c.instance.serial += 1;
    let next = review(&mut p, &c, 2);
    c.instance.serial += 1;
    assert_eq!(
        p.answer(next, &c, Choice::Once, 3, |_| panic!()),
        Response::Stale
    );
    assert_eq!(p.list().unwrap().records().count(), 0);
}
#[test]
fn remembered_approval_narrows_and_only_the_new_scope_is_shown() {
    let mut p = policy();
    let mut c = q();
    assert_eq!(
        decide(&mut p, &c, Choice::Remember),
        Response::Allowed(c.requested.clone())
    );
    c.instance.serial += 1;
    c.manifest = [4; 32];
    c.requested = Rights::from([Geometry(Some([9; 32]))]);
    assert_eq!(
        p.check(c.clone(), 3),
        Response::Allowed(c.requested.clone())
    );
    c.requested.insert(Desktop);
    c.declared.insert(Desktop);
    c.ceiling.insert(Desktop);
    let id = review(&mut p, &c, 4);
    assert_eq!(p.pending(id).unwrap().1, &Rights::from([Desktop]));
    assert_eq!(
        p.answer(id, &c, Choice::Cancel, 5, |_| panic!()),
        Response::Cancelled
    );
}
#[test]
fn caller_ceiling_and_declarations_are_checked_even_after_approval() {
    let mut p = policy();
    let c = q();
    decide(&mut p, &c, Choice::Remember);
    for i in 0..4 {
        let mut m = c.clone();
        match i {
            0 => m.ceiling.clear(),
            1 => m.declared.clear(),
            2 => m.who.user += 1,
            _ => m.instance.session += 1,
        }
        assert_eq!(p.check(m, 3), Response::Denied)
    }
    let mut other = c;
    other.who.code = [10; 32];
    other.interactive = false;
    assert_eq!(p.check(other, 4), Response::Denied)
}
#[test]
fn scoped_reset_is_atomic_keeps_other_grants_and_handles_failed_storage() {
    let mut p = policy();
    let c = q();
    decide(&mut p, &c, Choice::Remember);
    assert!(!p.reset_scopes(c.who, &Rights::new(), |_| panic!()));
    assert!(p.reset_scopes(
        c.who,
        &Rights::from([Geometry(None)]),
        |l| l.records().count() == 1
    ));
    let id = review(&mut p, &c, 4);
    assert_eq!(p.pending(id).unwrap().1, &Rights::from([Geometry(None)]));
    assert!(!p.reset_scopes(c.who, &Rights::from([Overlay]), |_| false));
    assert!(p.list().is_none() && p.pending(id).is_none());
}
#[test]
fn denials_survive_renames_and_verified_updates_until_reset() {
    let mut p = policy();
    let mut c = q();
    assert_eq!(decide(&mut p, &c, Choice::Deny), Response::Denied);
    c.manifest = [99; 32];
    c.instance.serial += 1;
    assert_eq!(p.check(c.clone(), 3), Response::Denied);
    let mut new = c.who;
    new.code = [5; 32];
    assert!(p.update(c.who, new, &c.declared, |_| true));
    c.who = new;
    assert_eq!(p.check(c.clone(), 4), Response::Denied);
    assert!(p.reset(new, None, |_| true));
    review(&mut p, &c, 5);
}
#[test]
fn unverified_replacements_and_new_scopes_never_inherit_grants() {
    let mut p = policy();
    let mut c = q();
    decide(&mut p, &c, Choice::Remember);
    let mut new = c.who;
    new.installation = [42; 32];
    assert!(!p.update(c.who, new, &c.declared, |_| panic!()));
    new = c.who;
    new.code = [5; 32];
    assert!(p.update(c.who, new, &Rights::from([Overlay]), |_| true));
    c.who = new;
    let id = review(&mut p, &c, 4);
    assert_eq!(p.pending(id).unwrap().1, &Rights::from([Geometry(None)]));
}
#[test]
fn failed_save_disables_all_extras_and_supersedes_reviews() {
    let mut p = policy();
    let c = q();
    let id = review(&mut p, &c, 0);
    let mut other = c.clone();
    other.who.installation = [11; 32];
    let other_id = review(&mut p, &other, 0);
    assert_eq!(
        p.answer(id, &c, Choice::Remember, 1, |_| false),
        Response::Storage
    );
    assert_eq!(
        p.answer(other_id, &other, Choice::Once, 1, |_| panic!()),
        Response::Stale
    );
    assert_eq!(p.check(c, 2), Response::Storage);
    assert!(p.list().is_none());
}
#[test]
fn background_retries_are_silent_and_interactive_requests_are_limited() {
    let mut p = policy();
    let mut c = q();
    c.interactive = false;
    for t in 0..100 {
        assert_eq!(p.check(c.clone(), t), Response::Denied)
    }
    c.interactive = true;
    let first = review(&mut p, &c, 100);
    p.retire(c.instance);
    assert_eq!(
        p.answer(first, &c, Choice::Remember, 101, |_| panic!()),
        Response::Stale
    );
    let second = review(&mut p, &c, 102);
    p.cancel_all();
    assert_eq!(
        p.answer(second, &c, Choice::Remember, 103, |_| panic!()),
        Response::Stale
    );
    assert_eq!(p.check(c.clone(), 104), Response::Busy);
    let third = review(&mut p, &c, WINDOW + 105);
    assert_eq!(
        p.answer(third, &c, Choice::Remember, WINDOW * 6, |_| panic!()),
        Response::Stale
    );
}
#[test]
fn changing_scope_while_prompt_is_visible_invalidates_the_reply() {
    let mut p = policy();
    let mut c = q();
    let id = review(&mut p, &c, 1);
    c.requested.remove(&Overlay);
    assert_eq!(
        p.answer(id, &c, Choice::Remember, 2, |_| panic!()),
        Response::Stale
    );
}

#[test]
fn replacing_a_registered_bundle_cancels_pending_extras_even_for_identical_code() {
    use sumi_bundle::{
        catalogue::{Location, Origin},
        installation::{Record, Registry},
    };

    let mut c = q();
    let old = c.who;
    let at = Location::new(Origin::Home, "Snow.app").unwrap();
    let record = Record {
        id: "org.sumi.snow".into(),
        installation: old.installation,
        code: old.code,
        manifest: c.manifest,
    };
    let mut p = policy();
    c.requested.remove(&Overlay);
    decide(&mut p, &c, Choice::Remember);
    c.requested.insert(Overlay);
    let id = review(&mut p, &c, 3);

    // Registry replacement precedes the policy reset in catalogue::persist.
    let new = Record {
        installation: [42; 32],
        ..record
    };
    let registry = Registry::restore(old.user, [7; 32], 2, vec![(at, new.clone())]).unwrap();
    let dir = std::env::temp_dir().join(format!(
        "appd-reinstall-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir(&dir).unwrap();
    assert!(p.reset(old, None, |l| store::save(&dir, &registry, l).is_ok()));
    assert_eq!(
        p.answer(id, &c, Choice::Remember, 4, |_| panic!()),
        Response::Stale
    );
    let (_, ledger) = store::load(&dir, old.user).unwrap().unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(ledger, Ledger::default());
    let mut recovered = Policy::new(old.user, 34, Some(ledger));
    assert_eq!(recovered.check(c.clone(), 5), Response::Denied);
    c.instance.session = 34;
    c.who.installation = new.installation;
    c.interactive = false;
    assert_eq!(recovered.check(c.clone(), 6), Response::Denied);
    c.interactive = true;
    let fresh = review(&mut recovered, &c, 7);
    assert_eq!(recovered.pending(fresh).unwrap().1, &c.requested);
}

#[test]
fn denial_after_partial_approval_is_quiet_and_revocation_wins_over_a_late_answer() {
    let mut p = policy();
    let mut c = q();
    c.requested.remove(&Overlay);
    decide(&mut p, &c, Choice::Remember);
    c.requested.insert(Overlay);
    let id = review(&mut p, &c, 3);
    assert_eq!(p.pending(id).unwrap().1, &Rights::from([Overlay]));
    assert_eq!(
        p.answer(id, &c, Choice::Deny, 4, |_| true),
        Response::Denied
    );
    let mut p = Policy::new(6, 34, p.list().cloned());
    c.instance.session = 34;
    for t in 0..10 {
        assert_eq!(p.check(c.clone(), t), Response::Denied);
    }
    let mut geometry = c.clone();
    geometry.requested.remove(&Overlay);
    assert_eq!(
        p.check(geometry.clone(), 10),
        Response::Allowed(geometry.requested)
    );
    assert!(p.reset_scopes(c.who, &Rights::from([Overlay]), |_| true));
    let id = review(&mut p, &c, 11);
    assert!(p.reset_scopes(c.who, &Rights::from([Geometry(None)]), |_| true));
    assert_eq!(
        p.answer(id, &c, Choice::Once, 12, |_| panic!()),
        Response::Stale
    );
    let next = review(&mut p, &c, 13);
    assert_eq!(p.pending(next).unwrap().1, &c.requested);
}

#[test]
fn desktop_data_never_falls_back_to_scratch_on_storage_loss_or_retry() {
    let dir = std::path::Path::new("/var/private/appd/6");
    let mut p = Policy::new(6, 33, None);
    assert_eq!(p.data_root(false, dir), Ok(None));
    assert_eq!(p.data_root(true, dir), Err(Response::Storage));
    p = policy();
    assert_eq!(p.data_root(true, dir), Ok(Some(dir)));
    let mut c = q();
    assert!(!p.reset(c.who, None, |_| false));
    c.requested.clear();
    for t in 0..2 {
        assert_eq!(p.check(c.clone(), t), Response::Allowed(Rights::new()));
        assert_eq!(p.data_root(true, dir), Err(Response::Storage));
    }
}

#[test]
fn an_unverifiable_subject_cannot_use_an_old_prompt_after_retry() {
    let mut p = policy();
    let c = q();
    let id = review(&mut p, &c, 1);
    let mut other = c.who;
    other.installation = [42; 32];
    assert!(!p.cancel_subject(other));
    assert!(p.cancel_subject(c.who));
    assert_eq!(
        p.answer(id, &c, Choice::Remember, 2, |_| panic!()),
        Response::Stale
    );
    assert_ne!(review(&mut p, &c, 3), id);
}

#[test]
fn replacing_one_users_copy_cannot_invalidate_or_inherit_another_users_grants() {
    // Even identical digest inputs must remain scoped to the authenticated UID.
    let mut first = q();
    let mut second = first.clone();
    second.who.user += 1;
    let mut a = policy();
    let mut b = Policy::new(
        second.who.user,
        second.instance.session,
        Some(Ledger::default()),
    );
    assert_eq!(
        decide(&mut a, &first, Choice::Remember),
        Response::Allowed(first.requested.clone())
    );
    assert_eq!(b.check(first.clone(), 3), Response::Denied);
    assert_eq!(decide(&mut b, &second, Choice::Deny), Response::Denied);
    assert!(!b.reset(first.who, None, |_| panic!()));
    assert!(a.reset(first.who, None, |_| true));
    first.who.installation = [42; 32];
    first.interactive = false;
    assert_eq!(a.check(first.clone(), 4), Response::Denied);
    assert_eq!(b.check(second, 4), Response::Denied);
    assert_eq!(b.list().unwrap().records().count(), 2);
    first.interactive = true;
    review(&mut a, &first, 5);
}

#[test]
fn grouped_optional_review_fits_even_the_last_installation_and_background_cannot_join() {
    use sumi_bundle::{
        catalogue::{Location, MAX_ENTRIES, Origin},
        installation::{MAX_INSTALLATIONS, Record, Registry},
    };
    let mut c = q();
    c.requested.insert(Desktop);
    c.declared.insert(Desktop);
    c.ceiling.insert(Desktop);
    // Exercise maximum-length directory and identity fields with all three
    // stored rights, except the two missing from the pending review.
    let mut ledger = Ledger::default();
    let mut records = Vec::new();
    for i in 0..MAX_INSTALLATIONS {
        let mut who = c.who;
        if i != 0 {
            who.installation[..8].copy_from_slice(&(i as u64).to_le_bytes());
        }
        let origin = if i < MAX_ENTRIES {
            Origin::Home
        } else {
            Origin::System
        };
        let at = Location::new(origin, &format!("{i:0251}.app")).unwrap();
        records.push((
            at,
            Record {
                id: format!("{}.{}.c", "a".repeat(63), "b".repeat(62)),
                installation: who.installation,
                code: who.code,
                manifest: c.manifest,
            },
        ));
        for &scope in &c.requested {
            if i != 0 {
                ledger.choices.insert((who, scope), Decision::Deny);
            }
        }
    }
    let registry = Registry::restore(c.who.user, [7; 32], records.len() as u64, records).unwrap();
    ledger
        .choices
        .insert((c.who, Geometry(None)), Decision::Allow);
    let mut p = Policy::new(c.who.user, c.instance.session, Some(ledger));
    let id = review(&mut p, &c, 0);
    assert_eq!(p.pending(id).unwrap().1, &Rights::from([Overlay, Desktop]));
    let mut background = c.clone();
    background.interactive = false;
    assert_eq!(p.check(background.clone(), 1), Response::Denied);
    assert_eq!(p.check(c.clone(), 2), Response::Joined(id));
    let dir = std::env::temp_dir().join(format!(
        "appd-capacity-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir(&dir).unwrap();
    let saved = p.answer(id, &c, Choice::Remember, 3, |next| {
        store::save(&dir, &registry, next).is_ok()
    });
    let recovered = store::load(&dir, c.who.user);
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(saved, Response::Allowed(c.requested.clone()));
    let (registry, ledger) = recovered.unwrap().unwrap();
    assert_eq!(registry.entries().count(), MAX_INSTALLATIONS);
    assert_eq!(ledger.records().count(), MAX_RECORDS);
    assert_eq!(p.list(), Some(&ledger));
    assert_eq!(
        p.check(background.clone(), 4),
        Response::Allowed(c.requested.clone())
    );
    assert!(p.reset_scopes(c.who, &Rights::from([Overlay]), |_| true));
    assert_eq!(p.check(background.clone(), 5), Response::Denied);
    background.requested.remove(&Overlay);
    assert_eq!(
        p.check(background.clone(), 6),
        Response::Allowed(background.requested)
    );
}

#[test]
fn stale_session_cannot_answer_a_new_review_with_the_same_number() {
    let mut c = q();
    let old = review(&mut policy(), &c, 1);
    c.instance.session += 1;
    let mut p = Policy::new(c.who.user, c.instance.session, Some(Ledger::default()));
    let current = review(&mut p, &c, 2);
    assert_eq!(current.number, old.number);
    assert_eq!(
        p.answer(old, &c, Choice::Remember, 3, |_| panic!()),
        Response::Stale
    );
    assert_eq!(p.pending(current).unwrap().0, &c);
    assert_eq!(
        p.answer(current, &c, Choice::Once, 4, |_| panic!()),
        Response::Allowed(c.requested)
    );
}

#[test]
fn pressure_refuses_the_whole_group_before_prompt_or_mutation() {
    let c = q();
    let mut ledger = Ledger::default();
    for i in 0..MAX_RECORDS - 1 {
        let mut other = c.who;
        other.installation[..8].copy_from_slice(&((i / 3) as u64).to_le_bytes());
        ledger.choices.insert(
            (other, [Overlay, Desktop, Geometry(None)][i % 3]),
            Decision::Allow,
        );
    }
    let mut p = Policy::new(c.who.user, c.instance.session, Some(ledger.clone()));
    let mut one = c.clone();
    one.requested.remove(&Overlay);
    let id = review(&mut p, &one, 1);
    let recent = p.recent.clone();
    assert_eq!(p.check(c, 2), Response::Busy);
    assert_eq!(p.list(), Some(&ledger));
    assert_eq!(p.recent, recent);
    assert_eq!(p.reviews.len(), 1);
    assert_eq!(p.pending(id), Some((&one, &one.requested)));
}
