use super::*;
use sumi_proto::{BUSY, NO_SPACE, dir::watch as w};
fn request(op: u8, seq: u64, cursor: u64) -> w::Request {
    w::Request { op, seq, cursor }
}
fn register(fs: &mut Fs<SimDisk>, key: u64, d: Node, who: &Who) -> u64 {
    fs.watch(key, d, who, request(w::REGISTER, 0, 0))
        .unwrap()
        .unwrap()
        .seq
}
fn next(fs: &mut Fs<SimDisk>, key: u64, d: Node, seq: &mut u64) -> w::Event {
    let e = fs
        .watch(key, d, &test(), request(w::WAIT, *seq, 0))
        .unwrap()
        .unwrap();
    assert_eq!(e.seq, *seq + 1);
    *seq = e.seq;
    e
}
#[test]
fn authorised_names_and_replacement_order() {
    let World { mut fs, tmp, .. } = world();
    let a = fs.mkdir(tmp, "a", 0o755, &test(), NOW).unwrap();
    let b = fs.mkdir(tmp, "b", 0o700, &test(), NOW).unwrap();
    let mut x = register(&mut fs, 11, a, &test());
    let mut y = register(&mut fs, 12, b, &test());
    assert!(
        fs.watch(13, b, &guest(), request(w::REGISTER, 0, 0))
            .is_err()
    );
    let f = put(&mut fs, a, "thing", &test(), b"hi").unwrap();
    let id = fs.stat(f).unwrap().file_id;
    for op in [w::CREATE, w::CHANGE] {
        let e = next(&mut fs, 11, a, &mut x);
        assert_eq!((e.op, e.name.as_str(), e.object), (op, "thing", id));
    }
    fs.mkdir(a, "another", 0o700, &test(), NOW).unwrap();
    next(&mut fs, 11, a, &mut x);
    fs.rename(a, "thing", "out", &test(), NOW).unwrap();
    let e = next(&mut fs, 11, a, &mut x);
    assert_eq!(
        (e.op, e.name.as_str(), e.to.as_str()),
        (w::RENAME, "thing", "out")
    );
    let old = put(&mut fs, b, "secret", &test(), b"0").unwrap();
    let old_id = fs.stat(old).unwrap().file_id;
    for _ in 0..2 {
        next(&mut fs, 12, b, &mut y);
    }
    fs.rename_between(a, "out", b, "secret", &test(), NOW)
        .unwrap();
    let e = next(&mut fs, 11, a, &mut x);
    assert_eq!(
        (e.op, e.name.as_str(), e.to.as_str()),
        (w::REMOVE, "out", "")
    );
    let e = next(&mut fs, 12, b, &mut y);
    assert_eq!((e.op, e.object), (w::REMOVE, old_id));
    let e = next(&mut fs, 12, b, &mut y);
    assert_eq!((e.op, e.name.as_str(), e.object), (w::CREATE, "secret", id));
    fs.write(f, 0, b"later", NOW).unwrap();
    fs.set_mode(b, "secret", 0o600, &test(), NOW).unwrap();
    for _ in 0..2 {
        assert_eq!(next(&mut fs, 12, b, &mut y).op, w::CHANGE);
    }
    assert!(!fs.watch_ready(11));
    assert_eq!(fs.watch(11, a, &test(), request(w::WAIT, x, 0)), Ok(None));
}

#[test]
fn overflow_scan_race_and_disconnect() {
    let World { mut fs, tmp, .. } = world();
    let x = register(&mut fs, 11, tmp, &test());
    let f = put(&mut fs, tmp, "one", &test(), b"1").unwrap();
    fs.mkdir(tmp, "two", 0o700, &test(), NOW).unwrap();
    let scan = |seq, at| request(w::SCAN, seq, at);
    let first = fs.watch(11, tmp, &test(), scan(0, 0)).unwrap().unwrap();
    assert_ne!(first.next, 0);
    for _ in 0..40 {
        fs.write(f, 0, b"hi", NOW).unwrap();
    }
    assert_eq!(
        fs.watch(11, tmp, &test(), scan(first.seq, first.next)),
        Err(BUSY)
    );
    fs.commit(NOW).unwrap();
    assert!(fs.watch_ready(11));
    let overflow = fs
        .watch(11, tmp, &test(), request(w::WAIT, x, 0))
        .unwrap()
        .unwrap();
    assert_eq!(overflow.op, w::OVERFLOW);
    assert_eq!(
        fs.watch(11, tmp, &test(), request(w::ACK, overflow.seq, 0)),
        Err(BUSY)
    );
    let a = fs.watch(11, tmp, &test(), scan(0, 0)).unwrap().unwrap();
    assert_eq!(
        fs.watch(11, tmp, &test(), request(w::ACK, a.seq, 0)),
        Err(BUSY)
    );
    let b = fs
        .watch(11, tmp, &test(), scan(a.seq, a.next))
        .unwrap()
        .unwrap();
    assert_eq!(
        (a.name.as_str(), b.name.as_str(), b.next),
        ("one", "two", 0)
    );
    fs.write(f, 0, b"later", NOW).unwrap();
    assert_eq!(
        fs.watch(11, tmp, &test(), request(w::ACK, b.seq, 0)),
        Err(BUSY)
    );
    let a = fs.watch(11, tmp, &test(), scan(0, 0)).unwrap().unwrap();
    let b = fs
        .watch(11, tmp, &test(), scan(a.seq, a.next))
        .unwrap()
        .unwrap();
    fs.watch(11, tmp, &test(), request(w::ACK, b.seq, 0))
        .unwrap();
    assert!(!fs.watch_ready(11));
    let mut fs = reopen(fs);
    assert!(
        fs.watch(11, tmp, &test(), request(w::WAIT, b.seq, 0))
            .is_err()
    );
    register(&mut fs, 11, tmp, &test());
    fs.unwatch(11);
    assert!(fs.watch(11, tmp, &test(), request(w::WAIT, 1, 0)).is_err());
}
#[test]
fn revocation_never_delivers_a_queued_private_name() {
    let World { mut fs, tmp, .. } = world();
    let a = fs.mkdir(tmp, "a", 0o755, &test(), NOW).unwrap();
    let d = fs.mkdir(a, "deep", 0o755, &test(), NOW).unwrap();
    let x = register(&mut fs, 11, d, &guest());
    put(&mut fs, d, "secret", &test(), b"hello").unwrap();
    fs.set_mode(tmp, "a", 0o700, &test(), NOW).unwrap();
    fs.set_mode(tmp, "a", 0o755, &test(), NOW).unwrap();
    assert!(fs.watch(11, d, &guest(), request(w::WAIT, x, 0)).is_err());
    fs.unwatch(11);
    fs.unlink(d, "secret", &test(), NOW).unwrap();
    register(&mut fs, 12, d, &guest());
    fs.unlink(a, "deep", &test(), NOW).unwrap();
    assert!(fs.watch_ready(12));
    assert!(fs.watch(12, d, &guest(), request(w::WAIT, 1, 0)).is_err());
}
#[test]
fn wrap_revokes_instead_of_reusing_a_sequence() {
    let World { mut fs, tmp, .. } = world();
    register(&mut fs, 11, tmp, &test());
    fs.force_wrap(11);
    fs.mkdir(tmp, "d", 0o700, &test(), NOW).unwrap();
    assert!(fs.watch_ready(11));
    assert!(fs.watch(11, tmp, &test(), request(w::WAIT, 1, 0)).is_err());
}
#[test]
fn bounded_per_uid_and_server() {
    let World { mut fs, tmp, .. } = world();
    let start = request(w::REGISTER, 0, 0);
    for id in 0..64 {
        let u = 1200 + id as u32 / 8;
        register(&mut fs, id, tmp, &Who::new(u, u, &[u]));
        if id == 7 {
            assert_eq!(
                fs.watch(65, tmp, &Who::new(u, u, &[u]), start),
                Err(NO_SPACE)
            );
        }
    }
    assert_eq!(fs.watch(66, tmp, &test(), start), Err(NO_SPACE));
    fs.unwatch(2);
    register(&mut fs, 66, tmp, &test());
}
