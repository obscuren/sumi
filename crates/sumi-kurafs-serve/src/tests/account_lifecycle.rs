use super::*;
use sumi_proto::{BUSY, IO, NO_SPACE, NOT_EMPTY};
const ROOT: &[u8] = b"root:0:0:root:/home/root:/bin/fude\n";
const BOTH: &[u8] =
    b"root:0:0:root:/home/root:/bin/fude\ntest:1000:1000:Test:/home/test:/bin/fude\n";

fn setup() -> (Fs<SimDisk>, Node, Node) {
    let mut fs = world().fs;
    let service = fs.open_storage("accountd", NOW).unwrap();
    put(&mut fs, service, "passwd", &root(), BOTH).unwrap();
    put(&mut fs, service, "retired", &root(), b"").unwrap();
    let data = put(
        &mut fs,
        Node::Homes,
        "test/precious",
        &test(),
        b"keep these exact bytes",
    )
    .unwrap();
    fs.commit(NOW).unwrap();
    (fs, service, data)
}
fn crash(fs: Fs<SimDisk>) -> Fs<SimDisk> {
    Fs::new(
        Pool::open(fs.into_pool().into_disk(), Mode::ReadWrite).unwrap(),
        POOL_UUID,
        test_uuid,
    )
}

#[test]
fn old_record_and_every_ready_marker_boundary() {
    for step in 0..=7 {
        let (mut fs, s, data) = setup();
        let original = fs
            .pool_mut()
            .volumes()
            .unwrap()
            .into_iter()
            .find(|v| v.name == "home/test")
            .unwrap()
            .uuid;
        assert_eq!(
            fs.prepare_removal("test", 1000, false, &[], NOW),
            Err(NOT_EMPTY)
        );
        assert!(fs.prepare_removal("test", 1002, true, &[], NOW).is_err());
        fs.prepare_removal("test", 1000, true, &[], NOW).unwrap();
        assert!(fs.stat(data).is_err());
        assert_eq!(fs.make_home("test", 1002, 1002, &[], true, NOW), Err(BUSY));
        assert_eq!(fs.prepare_removal("test", 1000, true, &[], NOW), Err(BUSY));
        let ticket = fs.pool().pending_homes().unwrap().pop().unwrap();
        assert_eq!(ticket.uuid, original);
        let mut stale = ticket.clone();
        stale.uuid = [4; 16];
        assert!(fs.pool_mut().resolve_home(&stale, true, NOW).is_err());
        if step >= 1 {
            put(&mut fs, s, "passwd.new", &root(), ROOT).unwrap();
        }
        if step >= 2 {
            put(&mut fs, s, "retired.new", &root(), b"1000\n").unwrap();
        }
        if step >= 3 {
            put(&mut fs, s, "new.ready", &root(), b"").unwrap();
        }
        if step >= 4 {
            fs.rename(s, "passwd.new", "passwd", &root(), NOW).unwrap();
        }
        if step >= 5 {
            fs.rename(s, "retired.new", "retired", &root(), NOW)
                .unwrap();
        }
        if step >= 6 {
            fs.unlink(s, "new.ready", &root(), NOW).unwrap();
        }
        fs.commit(NOW).unwrap();
        if step == 7 {
            fs.reconcile_homes(NOW).unwrap();
        }
        let mut fs = crash(fs);
        let passwd = fs.reconcile_homes(NOW).unwrap().unwrap();
        let mut fs = crash(fs);
        assert!(fs.pool().pending_homes().unwrap().is_empty());
        fs.homes_from(&passwd, &[], NOW).unwrap();
        if step < 3 {
            assert_eq!(read_all(&mut fs, data), b"keep these exact bytes");
            assert_eq!(
                fs.pool_mut().volume("home/test").unwrap(),
                Some(ticket.volume)
            );
        } else {
            assert!(fs.stat(data).is_err());
            assert_eq!(fs.pool_mut().volume("home/test").unwrap(), None);
            fs.make_home("test", 1002, 1002, &[], false, NOW).unwrap();
            let new = fs
                .pool_mut()
                .volumes()
                .unwrap()
                .into_iter()
                .find(|v| v.name == "home/test")
                .unwrap();
            assert_ne!(original, new.uuid);
            assert!(fs.pool_mut().resolve_home(&ticket, true, NOW).is_err());
        }
    }
}

#[test]
fn ambiguous_account_record_keeps_home_protected() {
    let (mut fs, s, data) = setup();
    fs.prepare_removal("test", 1000, true, &[], NOW).unwrap();
    put(&mut fs, s, "retired", &root(), b"invalid\n").unwrap();
    let mut fs = reopen(fs);
    assert_eq!(fs.reconcile_homes(NOW), Err(IO));
    fs.unlink(s, "retired", &root(), NOW).unwrap();
    assert_eq!(fs.reconcile_homes(NOW), Err(IO));
    assert!(fs.stat(data).is_err());
    put(&mut fs, s, "retired", &root(), b"1000\n").unwrap();
    fs.reconcile_homes(NOW).unwrap();
    assert_eq!(read_all(&mut fs, data), b"keep these exact bytes");
}

#[test]
fn saved_home_cannot_be_prepared() {
    let (mut fs, _, data) = setup();
    let Node::In { vol, .. } = data else { panic!() };
    let id = fs
        .pool_mut()
        .create_snapshot_set(
            sumi_kurafs::SnapshotRequest {
                members: &[vol],
                set: [100; 16],
                principal: 1000,
                kind: sumi_kurafs::SnapshotKind::Manual,
                utc_ns: Some(NOW),
                bucket: 0,
                label: b"keep",
            },
            NOW,
            || Ok([101; 16]),
        )
        .unwrap()
        .members[0];
    assert_eq!(
        fs.prepare_removal("test", 1000, true, &[], NOW),
        Err(sumi_proto::HAS_HISTORY)
    );
    assert!(fs.pool().pending_homes().unwrap().is_empty());
    assert_eq!(read_all(&mut fs, data), b"keep these exact bytes");
    assert_eq!(id.volume, vol);
}

#[test]
fn service_cap_reopens_and_reduces_without_truncating() {
    let mut fs = world().fs;
    let s = fs
        .open_storage_limited("accountd", Some(16384), NOW)
        .unwrap();
    let Node::In { vol, .. } = s else { panic!() };
    let f = put(&mut fs, s, "data", &root(), &[5; 4096]).unwrap();
    let mut fs = reopen(fs);
    assert_eq!(fs.open_storage_limited("accountd", Some(8192), NOW), Ok(s));
    assert_eq!(fs.open_storage("accountd", NOW), Ok(s));
    fs.pool_mut().storage_scope(Some(vol)).unwrap();
    let n = fs.pool().last_commit();
    assert_eq!(
        fs.with_room(NOW, |fs| fs.write(f, 4096, &[7; 4096], NOW)),
        Err(NO_SPACE)
    );
    assert_eq!(fs.pool().last_commit(), n);
    assert_eq!(read_all(&mut fs, f), [5; 4096]);
    assert!(fs.pool_mut().volume_usage(vol, n).unwrap().over_limit());
    fs.unlink(s, "data", &root(), NOW).unwrap();
    let mut fs = reopen(fs);
    assert_eq!(fs.pool().limits(vol).unwrap().limit, 8192);
    assert!(fs.stat(f).is_err());
}
