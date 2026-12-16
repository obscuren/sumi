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
