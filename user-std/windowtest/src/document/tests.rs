use super::*;
fn doc() -> Document<u32> {
    Document::open(1, 21, "draft", 7).unwrap()
}
#[test]
fn edit_during_delayed_save_as_keeps_newer_revision() {
    let mut d = doc();
    d.attach(22).unwrap();
    d.replace("first").unwrap();
    let s = d.begin(Some(8)).unwrap();
    assert_eq!(d.binding(), &7);
    assert!(d.begin(None).is_err());
    d.replace("second").unwrap();
    assert_eq!(d.close(21).unwrap(), Close::Closed);
    assert_eq!(s.text(), "first");
    assert_eq!(d.finish(s, ResultCode::Saved), Ok(None));
    assert_eq!(d.binding(), &8);
    assert!(d.dirty());
    assert_eq!(d.text(), "second");
}
#[test]
fn repeated_last_close_shares_decision_until_cancel() {
    let mut d = doc();
    d.replace("new").unwrap();
    let Close::Decide(ticket) = d.close(21).unwrap() else {
        panic!()
    };
    assert_eq!(d.close(21), Ok(Close::Decide(ticket)));
    d.cancel(ticket).unwrap();
    assert!(d.discard(ticket).is_err());
    let Close::Decide(next) = d.close(21).unwrap() else {
        panic!()
    };
    assert_ne!(ticket, next);
    let s = d.begin(None).unwrap();
    assert!(d.discard(next).is_err());
    assert_eq!(d.finish(s, ResultCode::Saved), Ok(Some(21)));
    assert!(d.replace("bad").is_err());
}
#[test]
fn failed_cancelled_and_uncertain_saves_retain_model() {
    for result in [
        ResultCode::Failed,
        ResultCode::Cancelled,
        ResultCode::Uncertain,
    ] {
        let mut d = doc();
        d.replace("new").unwrap();
        let _ = d.close(21).unwrap();
        let s = d.begin(Some(12)).unwrap();
        assert_eq!(d.finish(s, result), Ok(None));
        assert_eq!(d.binding(), &7);
        assert!(d.dirty());
        assert_eq!(d.uncertain(), result == ResultCode::Uncertain);
        if d.uncertain() {
            assert!(d.begin(None).is_err());
        }
        assert!(matches!(d.close(21), Ok(Close::Decide(_))));
    }
}
#[test]
fn stale_completion_and_newer_edits_do_not_close_a_view() {
    let mut d = doc();
    d.replace("a").unwrap();
    let old = d.begin(Some(2)).unwrap();
    let mut d = Document::open(2, 21, "a", 7).unwrap();
    d.replace("b").unwrap();
    let current = d.begin(Some(2)).unwrap();
    let Close::Decide(token) = d.close(21).unwrap() else {
        panic!()
    };
    assert_eq!(d.finish(old, ResultCode::Saved), Err(Error::Stale));
    d.replace("c").unwrap();
    assert_eq!(d.finish(current, ResultCode::Saved), Ok(None));
    assert!(d.discard(token).is_err());
    assert!(d.dirty());
    assert_eq!(d.close(21).map(|c| matches!(c, Close::Decide(_))), Ok(true));
}
#[test]
fn stale_close_cannot_affect_a_new_view() {
    let mut d = doc();
    d.replace("edit").unwrap();
    let Close::Decide(ticket) = d.close(21).unwrap() else {
        panic!()
    };
    d.attach(22).unwrap();
    assert_eq!(d.discard(ticket), Err(Error::Stale));
    assert_eq!(d.close(21), Ok(Close::Closed));
    let Close::Decide(ticket) = d.close(22).unwrap() else {
        panic!()
    };
    d.discard(ticket).unwrap();
    assert!(d.attach(23).is_err());
}
