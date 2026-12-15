use super::*;
use sumi_abi::Stamp;
use sumi_proto::{
    BUSY,
    kura::{Op, Prepare, Request, Row},
};

fn stamp() -> Stamp {
    Stamp {
        uid: 1000,
        gid: 1000,
        app: 7,
        pid: 17,
        groups: Default::default(),
        ngroups: 0,
    }
}
fn grant(q: &Request) -> Prepare {
    Prepare {
        request: q.clone(),
        uid: 1000,
        app: 7,
        pid: 17,
    }
}
fn change(fs: &Fs<SimDisk>, op: Op, vol: &str) -> Request {
    let mut q = Request::new(op);
    q.volume = vol.into();
    q.revision = fs.pool().last_commit();
    q.nonce = 901;
    q
}
#[test]
fn replay_after_restart_has_one_publication_and_charge() {
    let mut fs = world().fs;
    let mut q = change(&fs, Op::Save, "");
    q.label = "first".into();
    let done = fs.personal(1000, &q, NOW).unwrap();
    let n = fs.pool().last_commit();
    let mut fs = Fs::new(
        Pool::open(fs.into_pool().into_disk(), Mode::ReadWrite).unwrap(),
        POOL_UUID,
        test_uuid,
    );
    assert_eq!(fs.personal(1000, &q, NOW + 10), Ok(done));
    assert_eq!(fs.pool().last_commit(), n);
    assert!(fs.personal(1001, &q, NOW + 10).is_err());
    q.label = "changed".into();
    assert!(fs.personal(1000, &q, NOW).is_err());
    let points = fs.personal(1000, &Request::new(Op::Points), NOW).unwrap();
    assert_eq!(points.next, 0);
    assert!(matches!(points.row, Row::Point { number: 1, .. }));
    let u = fs.personal(1000, &Request::new(Op::Usage), NOW).unwrap();
    assert!(
        matches!(u.row,Row::Volume{charged,live,..}if charged==live+sumi_kurafs::quota::POINT_BYTES)
    );
    let mut drop = change(&fs, Op::Drop, "");
    drop.value = 1;
    let done = fs.personal(1000, &drop, NOW).unwrap();
    assert_eq!(fs.personal(1000, &drop, NOW), Ok(done));
    assert!(fs.pool_mut().check().unwrap().is_clean());
}
#[test]
fn approvals_bind_identity_arguments_revision_and_expiry() {
    let mut fs = world().fs;
    let mut q = change(&fs, Op::Quota, "home/guest");
    q.value = 4 << 20;
    assert_eq!(fs.personal(1000, &q, NOW), Err(DENIED));
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    assert_eq!(
        fs.consume(a, &Stamp { pid: 33, ..stamp() }, &q, NOW, 1),
        Err(DENIED)
    );
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    assert_eq!(
        fs.consume(a, &stamp(), &q, NOW, 120_000_000_001),
        Err(DENIED)
    );
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    let mut forged = q.clone();
    forged.value += 1;
    assert_eq!(fs.consume(a, &stamp(), &forged, NOW, 2), Err(DENIED));
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    put(&mut fs, Node::Homes, "guest/a", &guest(), b"new").unwrap();
    assert_eq!(fs.consume(a, &stamp(), &q, NOW, 2), Err(BUSY));
    fs.commit(NOW).unwrap();
    assert!(fs.prepare(grant(&q), NOW, 0).is_err());
    q.revision = fs.pool().last_commit();
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    let done = fs.consume(a, &stamp(), &q, NOW, 2).unwrap();
    let mut fs = reopen(fs);
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    assert_eq!(fs.consume(a, &stamp(), &q, NOW, 2), Ok(done));
    let v = fs.pool_mut().volume("home/guest").unwrap().unwrap();
    assert_eq!(fs.pool().limits(v).unwrap().limit, q.value);
    let wrong = change(&fs, Op::Remove, "home/test");
    assert_eq!(fs.prepare(grant(&wrong), NOW, 0).unwrap_err(), DENIED);
}
#[test]
fn management_only_removes_empty_managed_volumes() {
    let mut fs = world().fs;
    let name = "data/docs";
    let q = change(&fs, Op::Create, name);
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    fs.consume(a, &stamp(), &q, NOW, 1).unwrap();
    let root = fs.volume_root(name).unwrap();
    put(&mut fs, root, "x", &test(), b"x").unwrap();
    fs.commit(NOW).unwrap();
    let q = change(&fs, Op::Remove, name);
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    assert_eq!(
        fs.consume(a, &stamp(), &q, NOW, 1),
        Err(sumi_proto::NOT_EMPTY)
    );
    fs.unlink(root, "x", &test(), NOW).unwrap();
    fs.commit(NOW).unwrap();
    let q = change(&fs, Op::Remove, name);
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    fs.consume(a, &stamp(), &q, NOW, 1).unwrap();
    assert_eq!(fs.pool_mut().volume(name), Ok(None));
}

#[test]
fn evicted_results_require_a_new_authorization() {
    let mut fs = world().fs;
    let mut first = change(&fs, Op::Quota, "home/test");
    first.value = 8192;
    for i in 0..514 {
        let q = Request {
            revision: fs.pool().last_commit(),
            value: 8192 + i,
            ..first.clone()
        };
        let a = fs.prepare(grant(&q), NOW, 0).unwrap();
        fs.consume(a, &stamp(), &q, NOW, 1).unwrap();
    }
    let mut fs = reopen(fs);
    assert_eq!(fs.prepare(grant(&first), NOW, 0).unwrap_err(), BUSY);
    assert!(fs.pool_mut().check().unwrap().is_clean());
}
