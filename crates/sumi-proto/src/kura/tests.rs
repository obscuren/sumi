use super::*;
use crate::HEADER_LEN;

mod alert;
mod follow;
mod health;
mod maintenance;
mod notice;
mod rescue;
mod system;

#[test]
fn management_binding_and_truncation() {
    let mut q = Request::new(Op::Quota);
    q.volume = "home/test".into();
    q.value = 8192;
    q.warning = 4096;
    q.revision = 15;
    q.nonce = 101;
    assert_eq!(
        Request::from_target("kura.quota", &q.target()),
        Ok(q.clone())
    );
    assert!(Request::from_target("kura.snap", &q.target()).is_err());
    let mut b = [0; MAX];
    let n = q.encode(&mut b).unwrap();
    for end in 0..n {
        assert!(Request::decode(&b[..end]).is_err());
    }
    assert!(Request::decode(&b[..=n]).is_err());
    assert_eq!(Request::decode(&b[..n]), Ok(q.clone()));
    q.volume = "home/../etc".into();
    assert!(q.encode(&mut b).is_err());
    let r = Versions {
        name: "../x".into(),
        cursor: 0,
    };
    assert!(r.encode(&mut b).is_err());
}

#[test]
fn unknown_operation_tags_do_not_decode() {
    let mut b = [0; HEADER_LEN + 4 + 5 * 8];
    Header::new(MANAGE).encode(&mut b).unwrap();
    for tag in [OPS.len() as u8, u8::MAX] {
        b[HEADER_LEN..HEADER_LEN + 2].copy_from_slice(&[tag, 1]);
        assert_eq!(Request::decode(&b), Err(BAD_MESSAGE), "tag {tag}");
    }
}
