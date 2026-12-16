use super::*;
use crate::{Ask, point_name};
use std::format;
use std::string::String;
use sumi_kurafs::{SnapshotId, SnapshotKind, SnapshotRequest};
use sumi_proto::{BUSY, UNSUPPORTED, dir::TRUNCATE};

fn point(fs: &mut Fs<SimDisk>, n: u8) -> (SnapshotId, String) {
    let v = fs.pool_mut().volume("home/test").unwrap().unwrap();
    let id = fs
        .pool_mut()
        .create_snapshot_set(
            SnapshotRequest {
                principal: 1000,
                members: &[v],
                set: [n; 16],
                utc_ns: Some(NOW),
                kind: SnapshotKind::Manual,
                bucket: 0,
                label: if n == 21 { b"minute" } else { b"" },
            },
            NOW,
            || Ok([n + 100; 16]),
        )
        .unwrap()
        .members[0];
    let row = fs.pool().snapshots(v).unwrap().pop().unwrap();
    (id, point_name(&row))
}
fn home(fs: &mut Fs<SimDisk>) -> Node {
    fs.volume_root("home/test").unwrap()
}

#[test]
fn recovery_with_deleted_ancestors_gaps_and_pins() {
    use sumi_proto::kura::recovery::*;
    let mut fs = world().fs;
    let h = home(&mut fs);
    fs.mkdir(h, "d", 0o700, &test(), NOW).unwrap();
    let d = fs.lookup(h, "d", &test()).unwrap();
    fs.mkdir(d, "sub", 0o700, &test(), NOW).unwrap();
    let sub = fs.lookup(d, "sub", &test()).unwrap();
    let f = put(&mut fs, sub, "leaf", &test(), b"one").unwrap();
    let (a, _) = point(&mut fs, 21);
    point(&mut fs, 22);
    fs.rename(sub, "leaf", "away", &test(), NOW).unwrap();
    point(&mut fs, 23);
    fs.rename(sub, "away", "leaf", &test(), NOW).unwrap();
    let (latest, _) = point(&mut fs, 24);
    fs.write(f, 0, b"two", NOW).unwrap();
    point(&mut fs, 25);
    fs.unlink(sub, "leaf", &test(), NOW).unwrap();
    fs.unlink(d, "sub", &test(), NOW).unwrap();
    fs.unlink(h, "d", &test(), NOW).unwrap();
    fs.commit(NOW).unwrap();
    let mut q = Browse::history("d/sub/leaf");
    let mut pin = None;
    let mut rows = std::vec::Vec::new();
    loop {
        let r = fs.browse(h, &test(), &q, &mut pin).unwrap();
        assert!(r.live.is_none());
        rows.push(r.saved.unwrap());
        if r.next == 0 {
            break;
        }
        q.cursor = r.next;
    }
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[1].id, latest.guid);
    assert_eq!(rows[1].item, rows[2].item);
    assert!(rows[2].gap);
    assert!(!rows[3].gap);
    assert_eq!(rows[3].label, "minute");
    q.cursor = 0;
    q.action = SELECT;
    q.id = a.guid;
    fs.browse(h, &test(), &q, &mut pin).unwrap();
    assert_eq!(
        fs.pool_mut().remove_snapshot(a, 501, [17; 16], NOW),
        Err(sumi_kurafs::Error::Busy)
    );
    q.action = READ;
    assert_eq!(fs.browse(h, &test(), &q, &mut pin).unwrap().data, b"one");
    q.id = [255; 16];
    assert_eq!(
        fs.browse(h, &test(), &q, &mut pin).unwrap_err(),
        sumi_proto::NOT_FOUND
    );
    drop(pin);
    fs.pool_mut()
        .remove_snapshot(a, 501, [17; 16], NOW)
        .unwrap();
}

#[test]
fn historical_search_and_stale_continuation() {
    use sumi_proto::kura::recovery::*;
    let mut fs = world().fs;
    let h = home(&mut fs);
    fs.mkdir(h, "d", 0o700, &test(), NOW).unwrap();
    let d = fs.lookup(h, "d", &test()).unwrap();
    put(&mut fs, d, "f", &test(), b"one").unwrap();
    let (a, _) = point(&mut fs, 21);
    fs.set_mode(h, "d", 0o600, &test(), NOW).unwrap();
    let (hidden, _) = point(&mut fs, 22);
    fs.set_mode(h, "d", 0o700, &test(), NOW).unwrap();
    point(&mut fs, 23);
    let mut pin = None;
    let mut q = Browse::history("d/f");
    let r = fs.browse(h, &test(), &q, &mut pin).unwrap();
    assert!(r.live.is_some());
    assert_ne!(r.next, 0);
    q.cursor = r.next;
    let other = fs.browse(h, &test(), &q, &mut pin).unwrap();
    assert_eq!(other.next, 0);
    let member = other.saved.unwrap();
    assert_eq!(member.id, a.guid);
    assert!(!member.gap);
    point(&mut fs, 24);
    assert_eq!(fs.browse(h, &test(), &q, &mut pin).unwrap_err(), BUSY);
    q.cursor = 0;
    q.action = SELECT;
    for id in [hidden.guid, [9; 16]] {
        q.id = id;
        assert_eq!(
            fs.browse(h, &test(), &q, &mut pin).unwrap_err(),
            sumi_proto::NOT_FOUND
        );
    }
    q.id = a.guid;
    assert!(fs.browse(h, &root(), &q, &mut pin).is_err());
    assert!(pin.is_none());
}

#[test]
fn deleted_file_rename_gaps_identity_and_permissions() {
    let mut fs = world().fs;
    let h = home(&mut fs);
    fs.mkdir(h, "d", 0o700, &test(), NOW).unwrap();
    let d = fs.lookup(h, "d", &test()).unwrap();
    let f = put(&mut fs, d, "f", &test(), b"one").unwrap();
    let (_, first) = point(&mut fs, 21);
    point(&mut fs, 22);
    assert!(first.starts_with("2023-11-14T22-13-20Z-minute-"));
    assert!(fs.versions(d, "f", &test(), 0).unwrap().0.is_none());
    fs.rename(d, "f", "g", &test(), NOW).unwrap();
    point(&mut fs, 23);
    fs.rename(d, "g", "f", &test(), NOW).unwrap();
    fs.write(f, 0, b"one", NOW).unwrap();
    let (b, _) = point(&mut fs, 24);
    fs.set_mode(d, "f", 0o600, &test(), NOW).unwrap();
    let (c, _) = point(&mut fs, 25);
    fs.unlink(d, "f", &test(), NOW).unwrap();
    let (x, k) = fs.versions(d, "f", &test(), 0).unwrap();
    let (y, k2) = fs.versions(d, "f", &test(), k).unwrap();
    let (z, end) = fs.versions(d, "f", &test(), k2).unwrap();
    let (x, y, z) = (x.unwrap(), y.unwrap(), z.unwrap());
    assert_eq!((x.point, y.point, z.point.number, end), (c, b, 2, 0));
    assert_ne!(x.identity, y.identity);
    assert_ne!(y.identity, z.identity);
    assert_eq!(fs.versions(d, "f", &test(), 99).unwrap_err(), BUSY);
    let path = format!("d/.versions/{first}/f");
    let file = fs.lookup(h, &path, &test()).unwrap();
    assert_eq!(read_all(&mut fs, file), b"one");
    assert!(fs.lookup(h, &path, &guest()).is_err());
    assert!(fs.lookup(Node::Homes, ".versions", &test()).is_err());
    put(&mut fs, d, "f", &test(), b"new").unwrap();
    assert_eq!(fs.versions(d, "f", &test(), k).unwrap_err(), BUSY);
    fs.unlink(d, "f", &test(), NOW).unwrap();
    let private = fs.open_storage("secret", NOW).unwrap();
    assert!(fs.lookup(private, ".versions", &root()).is_err());
    fs.unlink(h, "d", &test(), NOW).unwrap();
    let f = fs
        .lookup(h, &format!(".versions/{first}/d/f"), &test())
        .unwrap();
    assert_eq!(read_all(&mut fs, f), b"one");
}

#[test]
fn no_invisible_ancestor_or_generation_alias() {
    let mut fs = world().fs;
    let h = home(&mut fs);
    fs.set_mode(Node::Homes, "test", 0o755, &test(), NOW)
        .unwrap();
    let d = fs.mkdir(h, "d", 0o755, &test(), NOW).unwrap();
    let f = put(&mut fs, d, "f", &test(), b"one").unwrap();
    fs.set_mode(d, "f", 0o644, &test(), NOW).unwrap();
    let (a, _) = point(&mut fs, 21);
    fs.set_mode(h, "d", 0o700, &test(), NOW).unwrap();
    fs.write(f, 0, b"two", NOW).unwrap();
    let (_, hidden) = point(&mut fs, 22);
    fs.set_mode(h, "d", 0o755, &test(), NOW).unwrap();
    fs.unlink(d, "f", &test(), NOW).unwrap();
    put(&mut fs, d, "f", &test(), b"one").unwrap();
    let (latest, next) = fs.versions(d, "f", &guest(), 0).unwrap();
    assert_eq!(next, 0);
    assert_eq!(latest.unwrap().point, a);
    let at = fs.lookup(d, ".versions", &guest()).unwrap();
    let (list, _) = fs.read_dir(at, &guest(), 0, 4096).unwrap();
    assert_eq!(list.len(), 1);
    assert!(fs.lookup(at, &hidden, &guest()).is_err());
    fs.set_mode(Node::Homes, "test", 0o700, &test(), NOW)
        .unwrap();
    assert!(fs.read_dir(at, &guest(), 0, 4096).is_err());
    assert!(fs.versions(d, "f", &guest(), 0).is_err());
}

#[test]
fn saved_connections_are_immutable_and_pinned() {
    let mut fs = world().fs;
    let h = home(&mut fs);
    put(&mut fs, h, "a", &test(), b"old").unwrap();
    fs.set_mode(h, "a", 0o700, &test(), NOW).unwrap();
    let (id, first) = point(&mut fs, 21);
    let (_, second) = point(&mut fs, 22);
    let at = format!(".versions/{first}");
    let d = fs.lookup(h, &at, &test()).unwrap();
    let f = fs.open(d, "a", 0, 0, &test(), NOW).unwrap().node;
    let pin = fs.pin(f).unwrap();
    assert!(fs.lookup(d, ".versions", &test()).is_err());
    assert!(
        fs.read_dir(h, &test(), 0, 4096)
            .unwrap()
            .0
            .iter()
            .all(|(n, _)| n != ".versions")
    );
    assert!(fs.open(d, "a", WRITE | TRUNCATE, 0, &test(), NOW).is_err());
    assert!(
        fs.open(h, &format!("{at}/a"), WRITE, 0, &test(), NOW)
            .is_err()
    );
    assert!(fs.write(f, 0, b"no", NOW).is_err());
    assert!(fs.set_size(f, 0, NOW).is_err());
    assert!(fs.set_mtime(f, &test(), None, true, NOW).is_err());
    assert!(fs.set_mode(d, "a", 0o777, &test(), NOW).is_err());
    assert!(fs.mkdir(d, "b", 0o777, &test(), NOW).is_err());
    assert!(fs.unlink(d, "a", &test(), NOW).is_err());
    assert!(fs.rename_between(d, "a", h, "b", &test(), NOW).is_err());
    assert!(fs.rename_between(h, "a", d, "b", &test(), NOW).is_err());
    assert_eq!(
        fs.version_of(f, &test(), Ask::Snapshot).err(),
        Some(UNSUPPORTED)
    );
    assert_eq!(
        fs.version_of(f, &test(), Ask::Slice).err(),
        Some(UNSUPPORTED)
    );
    let history = fs.lookup(h, ".versions", &test()).unwrap();
    let (names, key) = fs
        .read_dir(
            history,
            &test(),
            0,
            second.len() + sumi_proto::dir::ENTRY_OVERHEAD,
        )
        .unwrap();
    assert_eq!(names[0].0, second);
    assert_ne!(key, 0);
    assert_eq!(
        fs.read_dir(history, &test(), key, 4096).unwrap().0[0].0,
        first
    );
    assert!(
        fs.pool_mut()
            .remove_snapshot(id, 1000, [99; 16], NOW)
            .is_err()
    );
    drop(pin);
    fs.pool_mut()
        .remove_snapshot(id, 1000, [99; 16], NOW)
        .unwrap();
    assert!(fs.read(f, 0, 3).is_err());
    assert!(fs.read_dir(history, &test(), key, 4096).is_err());
}

#[test]
fn historical_navigation_can_select_authorised_sibling_without_partial_recursive_restore() {
    use crate::RecoveryScope;
    use sumi_proto::kura::recovery::*;
    let mut fs = world().fs;
    let h = home(&mut fs);
    let d = fs.mkdir(h, "folder", 0o700, &test(), NOW).unwrap();
    put(&mut fs, d, "public", &test(), b"one").unwrap();
    put(&mut fs, d, "hidden", &test(), b"secret").unwrap();
    fs.set_mode(d, "hidden", 0, &test(), NOW).unwrap();
    let (a, _) = point(&mut fs, 41);
    let mut q = Browse::history("folder");
    q.id = a.guid;
    q.action = SELECT;
    let mut pin = None;
    fs.browse(h, &test(), &q, &mut pin).unwrap();
    q.action = LIST;
    assert!(fs.browse(h, &test(), &q, &mut pin).is_err());
    q.action = NAVIGATE;
    let shown = fs.browse(h, &test(), &q, &mut pin).unwrap();
    assert_eq!(shown.entries.len(), 1);
    assert_eq!(shown.entries[0].0, "public");
    q.current = true;
    assert!(fs.browse(h, &test(), &q, &mut pin).is_err());
    let scope = RecoveryScope {
        pin: pin.as_ref().unwrap(),
        home: false,
        destination: None,
    };
    let mut t = Transaction {
        action: PLAN,
        id: a.guid,
        path: q.path,
        mode: AS_COPY,
        ..Default::default()
    };
    assert!(fs.review_restore(&scope, &t, [4; 16], NOW).is_err());
    t.child = "hidden".into();
    assert!(fs.review_restore(&scope, &t, [5; 16], NOW).is_err());
    t.child = "public".into();
    assert_eq!(
        fs.review_restore(&scope, &t, [6; 16], NOW)
            .unwrap()
            .report
            .created,
        1
    );
}

#[test]
fn saved_child_copy_rejects_retargeting_and_ends_destination_watch() {
    use crate::RecoveryScope;
    use sumi_proto::{dir::watch as w, kura::recovery::*};
    let mut fs = world().fs;
    let h = home(&mut fs);
    fs.mkdir(h, "folder", 0o700, &test(), NOW).unwrap();
    let d = fs.lookup(h, "folder", &test()).unwrap();
    let live = put(&mut fs, d, "leaf", &test(), b"one").unwrap();
    put(&mut fs, d, "other", &test(), b"two").unwrap();
    let (a, _) = point(&mut fs, 41);
    fs.write(live, 0, b"six", NOW).unwrap();
    let mut q = Browse::history("folder");
    q.action = SELECT;
    q.id = a.guid;
    let mut pin = None;
    fs.browse(h, &test(), &q, &mut pin).unwrap();
    q.id = [9; 16];
    assert!(fs.browse(h, &test(), &q, &mut pin).is_err());
    assert!(pin.is_none());
    q.id = a.guid;
    fs.browse(h, &test(), &q, &mut pin).unwrap();
    let ask = Transaction {
        action: PLAN,
        id: a.guid,
        path: q.path,
        child: "leaf".into(),
        to: "copy".into(),
        destination: [3; 16],
        mode: AS_COPY,
        ..Default::default()
    };
    let scope = RecoveryScope {
        pin: pin.as_ref().unwrap(),
        home: false,
        destination: Some(d),
    };
    let apply = |plan: &crate::RestorePlan| Transaction {
        action: APPLY,
        op: plan.report.op,
        digest: plan.report.digest,
        ..ask.clone()
    };
    let before = fs.review_restore(&scope, &ask, [4; 16], NOW).unwrap();
    fs.rename(h, "folder", "moved", &test(), NOW).unwrap();
    fs.mkdir(h, "folder", 0o700, &test(), NOW).unwrap();
    let new = fs.lookup(h, "folder", &test()).unwrap();
    assert!(
        fs.execute_restore(&scope, &apply(&before), &before)
            .is_err()
    );
    let scope = RecoveryScope {
        destination: Some(new),
        ..scope
    };
    assert!(
        fs.execute_restore(&scope, &apply(&before), &before)
            .is_err()
    );
    assert!(fs.lookup(d, "copy", &test()).is_err());
    assert!(fs.lookup(new, "copy", &test()).is_err());

    let collision = fs.review_restore(&scope, &ask, [5; 16], NOW).unwrap();
    let created = put(&mut fs, new, "copy", &test(), b"two").unwrap();
    assert!(
        fs.execute_restore(&scope, &apply(&collision), &collision)
            .is_err()
    );
    assert_eq!(fs.read(created, 0, 3).unwrap(), b"two");
    assert!(fs.review_restore(&scope, &ask, [6; 16], NOW).is_err());
    let ask = Transaction {
        to: "fresh".into(),
        ..ask
    };
    let plan = fs.review_restore(&scope, &ask, [7; 16], NOW).unwrap();
    let prior = fs
        .watch(
            71,
            new,
            &test(),
            w::Request {
                op: w::REGISTER,
                seq: 0,
                cursor: 0,
            },
        )
        .unwrap()
        .unwrap();
    assert!(!fs.watch_ready(71));
    let apply = Transaction {
        action: APPLY,
        op: plan.report.op,
        digest: plan.report.digest,
        ..ask
    };
    let res = fs.execute_restore(&scope, &apply, &plan).unwrap();
    assert_eq!(res.destination, "/home/test/folder/fresh");
    assert_eq!(res.undo, [0; 16]);
    assert!(fs.watch_ready(71));
    assert!(
        fs.watch(
            71,
            new,
            &test(),
            w::Request {
                op: w::WAIT,
                seq: prior.seq,
                cursor: 0
            }
        )
        .is_err()
    );
    let copy = fs.lookup(new, "fresh", &test()).unwrap();
    assert_eq!(fs.read(copy, 0, 3).unwrap(), b"one");
    assert_eq!(fs.read(live, 0, 3).unwrap(), b"six");
    assert!(fs.lookup(new, "other", &test()).is_err());
    assert!(
        fs.restore_result(h, &guest(), "folder/leaf", res.op)
            .is_err()
    );
    assert_eq!(
        fs.restore_result(h, &test(), "folder/leaf", res.op)
            .unwrap()
            .phase,
        AS_COPY
    );
}

#[test]
fn replacing_a_file_requires_home_authority_and_a_fresh_plan() {
    use crate::RecoveryScope;
    use sumi_proto::kura::recovery::*;
    let mut fs = world().fs;
    let h = home(&mut fs);
    let f = put(&mut fs, h, "note", &test(), b"one").unwrap();
    let (saved, _) = point(&mut fs, 21);
    let mut q = Browse::history("note");
    q.action = SELECT;
    q.id = saved.guid;
    let mut pin = None;
    fs.browse(h, &test(), &q, &mut pin).unwrap();
    let mut t = Transaction {
        action: PLAN,
        path: q.path,
        id: q.id,
        mode: EXACT,
        ..Default::default()
    };
    fs.write(f, 0, b"two", NOW).unwrap();
    let scope = RecoveryScope {
        pin: pin.as_ref().unwrap(),
        destination: None,
        home: false,
    };
    assert!(fs.review_restore(&scope, &t, [7; 16], NOW).is_err());
    let scope = RecoveryScope {
        home: true,
        ..scope
    };
    let plan = fs.review_restore(&scope, &t, [7; 16], NOW).unwrap();
    assert_ne!(plan.report.undo, [0; 16]);
    fs.write(f, 0, b"six", NOW).unwrap();
    t.action = APPLY;
    t.op = plan.report.op;
    t.digest = plan.report.digest;
    t.flags = LOSSES;
    assert!(fs.execute_restore(&scope, &t, &plan).is_err());
    assert_eq!(fs.read(f, 0, 3).unwrap(), b"six");
    t.action = PLAN;
    t.op = [0; 16];
    t.digest = [0; 32];
    t.flags = 0;
    let plan = fs.review_restore(&scope, &t, [8; 16], NOW).unwrap();
    t.action = APPLY;
    t.op = plan.report.op;
    t.digest = plan.report.digest;
    t.flags = LOSSES;
    // A group sync of the already reviewed bytes may race the dialog.
    fs.commit(NOW).unwrap();
    let result = fs.execute_restore(&scope, &t, &plan).unwrap();
    assert_eq!(result.phase, EXACT);
    assert!(fs.read(f, 0, 3).is_err());
    let live = fs.lookup(h, "note", &test()).unwrap();
    assert_eq!(fs.read(live, 0, 3).unwrap(), b"one");
    assert_eq!(
        fs.restore_result(h, &test(), "note", result.op)
            .unwrap()
            .undo,
        result.undo
    );
    assert_eq!(
        fs.restore_result(h, &test(), "note", result.op)
            .unwrap()
            .charge,
        sumi_kurafs::quota::POINT_BYTES
    );
    let revision = fs.pool().last_commit();
    let charge = fs
        .pool_mut()
        .volume_usage(saved.volume, revision)
        .unwrap()
        .charged();
    for tag in [9, 10] {
        let ask = Transaction {
            action: PLAN,
            flags: 0,
            op: [0; 16],
            digest: [0; 32],
            ..t.clone()
        };
        let next = fs.review_restore(&scope, &ask, [tag; 16], NOW).unwrap();
        assert_ne!(next.report.op, result.op);
        assert_eq!(next.report.phase, UNCHANGED);
        assert_eq!(
            (next.report.created, next.report.removed, next.report.charge),
            (0, 0, 0)
        );
        let apply = Transaction {
            action: APPLY,
            op: next.report.op,
            digest: next.report.digest,
            ..ask
        };
        let done = fs.execute_restore(&scope, &apply, &next).unwrap();
        assert_eq!(done.phase, UNCHANGED);
        assert_eq!(done.undo, [0; 16]);
        assert_eq!(fs.pool().last_commit(), revision);
        assert_eq!(
            fs.pool_mut()
                .volume_usage(saved.volume, revision)
                .unwrap()
                .charged(),
            charge
        );
    }
    let point = fs.pool().snapshots(saved.volume).unwrap().pop().unwrap().id;
    let r = fs.pool_mut().open_snapshot(point).unwrap();
    let Node::In { obj, .. } = f else {
        unreachable!()
    };
    let mut bytes = [0; 3];
    fs.pool_mut().snapshot_read(&r, obj, 0, &mut bytes).unwrap();
    assert_eq!(&bytes, b"six");
}

#[test]
fn folders_merge_exact_and_undo_preserve_every_live_byte() {
    use crate::RecoveryScope;
    use sumi_proto::kura::recovery::*;
    let mut fs = world().fs;
    let h = home(&mut fs);
    let d = fs.mkdir(h, "project", 0o700, &test(), NOW).unwrap();
    let sub = fs.mkdir(d, "sub", 0o700, &test(), NOW).unwrap();
    let f = put(&mut fs, sub, "leaf", &test(), b"one").unwrap();
    fs.mkdir(d, "empty", 0o700, &test(), NOW).unwrap();
    put(&mut fs, d, "old", &test(), b"only").unwrap();
    let (saved, _) = point(&mut fs, 21);
    fs.unlink(d, "empty", &test(), NOW).unwrap();
    fs.unlink(d, "old", &test(), NOW).unwrap();
    let extra = put(&mut fs, d, "extra", &test(), b"keep").unwrap();
    let clash = put(&mut fs, d, "empty", &test(), b"now-file").unwrap();
    fs.write(f, 0, b"two", NOW).unwrap();
    let mut q = Browse::history("project");
    q.action = SELECT;
    q.id = saved.guid;
    let mut pin = None;
    fs.browse(h, &test(), &q, &mut pin).unwrap();
    let s = RecoveryScope {
        pin: pin.as_ref().unwrap(),
        destination: None,
        home: true,
    };
    let base = Transaction {
        action: PLAN,
        path: q.path,
        id: q.id,
        mode: COMBINE,
        ..Default::default()
    };
    let t = base.clone();
    let plan = fs.review_restore(&s, &t, [7; 16], NOW).unwrap();
    assert_ne!(plan.report.undo, [0; 16]);
    assert_eq!(plan.report.skipped, 2);
    let apply = Transaction {
        action: APPLY,
        op: plan.report.op,
        digest: plan.report.digest,
        ..t
    };
    fs.execute_restore(&s, &apply, &plan).unwrap();
    assert_eq!(fs.lookup(d, "extra", &test()).unwrap(), extra);
    assert_eq!(fs.lookup(d, "empty", &test()).unwrap(), clash);
    assert_eq!(fs.read(f, 0, 3).unwrap(), b"two");
    let old = fs.lookup(d, "old", &test()).unwrap();
    assert_eq!(fs.read(old, 0, 8).unwrap(), b"only");
    let plan = fs.review_restore(&s, &base, [9; 16], NOW).unwrap();
    assert_eq!(plan.report.phase, UNCHANGED);
    let mut pick = Transaction {
        use_saved: std::vec!["empty".into()],
        ..base.clone()
    };
    assert!(fs.review_restore(&s, &pick, [29; 16], NOW).is_err());
    pick.use_saved = std::vec!["sub/leaf".into()];
    let plan = fs.review_restore(&s, &pick, [30; 16], NOW).unwrap();
    assert_ne!(plan.report.undo, [0; 16]);
    assert_eq!(plan.report.removed, 1);
    assert_eq!(plan.report.skipped, 1);
    let apply = Transaction {
        action: APPLY,
        flags: LOSSES,
        op: plan.report.op,
        digest: plan.report.digest,
        ..pick
    };
    fs.execute_restore(&s, &apply, &plan).unwrap();
    let f = fs.lookup(d, "sub/leaf", &test()).unwrap();
    assert_eq!(read_all(&mut fs, f), b"one");
    assert_eq!(fs.lookup(d, "extra", &test()).unwrap(), extra);
    assert_eq!(fs.lookup(d, "empty", &test()).unwrap(), clash);
    let exact = Transaction {
        mode: EXACT,
        ..base
    };
    let plan = fs.review_restore(&s, &exact, [10; 16], NOW).unwrap();
    let mut apply = Transaction {
        action: APPLY,
        op: plan.report.op,
        digest: plan.report.digest,
        ..exact.clone()
    };
    assert!(fs.execute_restore(&s, &apply, &plan).is_err());
    apply.flags = LOSSES;
    fs.write(f, 0, b"six", NOW).unwrap();
    assert!(fs.execute_restore(&s, &apply, &plan).is_err());
    let plan = fs.review_restore(&s, &exact, [11; 16], NOW).unwrap();
    apply.op = plan.report.op;
    apply.digest = plan.report.digest;
    let receipt = fs.execute_restore(&s, &apply, &plan).unwrap();
    assert_ne!(receipt.undo, [0; 16]);
    let repeat = fs.review_restore(&s, &exact, [12; 16], NOW).unwrap();
    assert_eq!(repeat.report.phase, UNCHANGED);
    assert_eq!(repeat.report.undo, [0; 16]);
    let mut fs = reopen(fs);
    let new = fs.lookup(h, "project/sub/leaf", &test()).unwrap();
    assert_eq!(fs.read(new, 0, 3).unwrap(), b"one");
    assert!(fs.lookup(h, "project/extra", &test()).is_err());
    let empty = fs.lookup(h, "project/empty", &test()).unwrap();
    assert!(fs.read_dir(empty, &test(), 0, 200).unwrap().0.is_empty());
    let point = fs.pool().snapshots(saved.volume).unwrap().pop().unwrap().id;
    assert_eq!(point.guid, receipt.undo);
    let r = fs.pool_mut().open_snapshot(point).unwrap();
    for (node, expected) in [
        (extra, b"keep".as_slice()),
        (clash, b"now-file".as_slice()),
        (f, b"six".as_slice()),
    ] {
        let Node::In { obj, .. } = node else {
            unreachable!()
        };
        let mut bytes = [0; 12];
        let n = fs.pool_mut().snapshot_read(&r, obj, 0, &mut bytes).unwrap();
        assert_eq!(&bytes[..n], expected);
    }
}

#[test]
fn folders_missing_parent_consent_and_denied_descendants() {
    use crate::RecoveryScope;
    use sumi_proto::kura::recovery::*;
    let mut fs = world().fs;
    let h = home(&mut fs);
    let a = fs.mkdir(h, "parent", 0o700, &test(), NOW).unwrap();
    let b = fs.mkdir(a, "child", 0o700, &test(), NOW).unwrap();
    let d = fs.mkdir(b, "data", 0o700, &test(), NOW).unwrap();
    put(&mut fs, d, "f", &test(), b"hello").unwrap();
    fs.set_mode(d, "f", 0, &test(), NOW).unwrap();
    let (hidden, _) = point(&mut fs, 21);
    fs.set_mode(d, "f", 0o600, &test(), NOW).unwrap();
    let (saved, _) = point(&mut fs, 22);
    for (dir, key) in [(d, "f"), (b, "data"), (a, "child"), (h, "parent")] {
        fs.unlink(dir, key, &test(), NOW).unwrap();
    }
    fs.commit(NOW).unwrap();
    let mut pin = None;
    for id in [hidden.guid, saved.guid] {
        let mut q = Browse::history("parent/child/data");
        q.id = id;
        q.action = SELECT;
        fs.browse(h, &test(), &q, &mut pin).unwrap();
        let s = RecoveryScope {
            pin: pin.as_ref().unwrap(),
            destination: None,
            home: false,
        };
        let t = Transaction {
            action: PLAN,
            path: q.path,
            id,
            mode: AS_COPY,
            ..Default::default()
        };
        let review = fs.review_restore(&s, &t, [65; 16], NOW);
        if id == hidden.guid {
            assert!(review.is_err());
            continue;
        }
        let plan = review.unwrap();
        assert_eq!(plan.report.missing, 2);
        assert_eq!(plan.report.created, 4);
        let mut apply = Transaction {
            action: APPLY,
            op: plan.report.op,
            digest: plan.report.digest,
            ..t
        };
        assert!(fs.execute_restore(&s, &apply, &plan).is_err());
        assert!(fs.lookup(h, "parent", &test()).is_err());
        apply.flags = PARENTS;
        let out = fs.execute_restore(&s, &apply, &plan).unwrap();
        let path = out.destination.strip_prefix("/home/test/").unwrap();
        let n = fs.lookup(h, &format!("{path}/f"), &test()).unwrap();
        assert_eq!(read_all(&mut fs, n), b"hello");
        assert!(fs.lookup(h, "parent/child/data", &test()).is_err());
    }
}

#[test]
fn former_parent_file_allows_saved_selection_and_alternate_copy() {
    use crate::RecoveryScope;
    use sumi_proto::kura::recovery::*;
    let mut fs = world().fs;
    let h = home(&mut fs);
    fs.mkdir(h, "d", 0o700, &test(), NOW).unwrap();
    put(&mut fs, h, "d/leaf", &test(), b"one").unwrap();
    let (a, _) = point(&mut fs, 21);
    fs.rename(h, "d", "away", &test(), NOW).unwrap();
    let file = put(&mut fs, h, "d", &test(), b"live").unwrap();
    let mut pin = None;
    let mut q = Browse::history("d");
    q.action = SELECT;
    q.id = a.guid;
    fs.browse(h, &test(), &q, &mut pin).unwrap();
    q.action = READ;
    q.child = "leaf".into();
    assert_eq!(fs.browse(h, &test(), &q, &mut pin).unwrap().data, b"one");
    q = Browse::history("d/leaf");
    let found = fs.browse(h, &test(), &q, &mut pin).unwrap();
    assert!(found.live.is_none());
    assert_eq!(found.saved.unwrap().id, a.guid);
    q.action = SELECT;
    q.id = a.guid;
    fs.browse(h, &test(), &q, &mut pin).unwrap();
    let mut ask = Transaction {
        action: PLAN,
        id: a.guid,
        path: q.path,
        mode: EXACT,
        ..Default::default()
    };
    let mut scope = RecoveryScope {
        pin: pin.as_ref().unwrap(),
        home: true,
        destination: None,
    };
    assert!(fs.review_restore(&scope, &ask, [7; 16], NOW).is_err());
    scope.destination = Some(h);
    ask.mode = AS_COPY;
    ask.to = "copy".into();
    ask.destination = [3; 16];
    let plan = fs.review_restore(&scope, &ask, [8; 16], NOW).unwrap();
    let apply = Transaction {
        action: APPLY,
        op: plan.report.op,
        digest: plan.report.digest,
        ..ask
    };
    fs.execute_restore(&scope, &apply, &plan).unwrap();
    assert_eq!(fs.lookup(h, "d", &test()).unwrap(), file);
    assert_eq!(fs.read(file, 0, 4).unwrap(), b"live");
    let copy = fs.lookup(h, "copy", &test()).unwrap();
    assert_eq!(fs.read(copy, 0, 3).unwrap(), b"one");
}

#[test]
fn exact_restore_distinguishes_holes_from_allocated_zeroes() {
    use crate::RecoveryScope;
    use sumi_proto::kura::recovery::*;
    let mut fs = world().fs;
    let h = home(&mut fs);
    let f = put(&mut fs, h, "sparse", &test(), b"start").unwrap();
    fs.write(f, 8192, b"end", NOW).unwrap();
    let (a, _) = point(&mut fs, 21);
    fs.write(f, 4096, &[0], NOW).unwrap();
    let mut pin = None;
    let mut q = Browse::history("sparse");
    q.action = SELECT;
    q.id = a.guid;
    fs.browse(h, &test(), &q, &mut pin).unwrap();
    let scope = RecoveryScope {
        pin: pin.as_ref().unwrap(),
        home: true,
        destination: None,
    };
    let ask = Transaction {
        action: PLAN,
        id: a.guid,
        path: q.path,
        mode: EXACT,
        ..Default::default()
    };
    let plan = fs.review_restore(&scope, &ask, [7; 16], NOW).unwrap();
    assert_ne!(plan.report.undo, [0; 16]);
    let apply = Transaction {
        action: APPLY,
        flags: LOSSES,
        op: plan.report.op,
        digest: plan.report.digest,
        ..ask.clone()
    };
    fs.execute_restore(&scope, &apply, &plan).unwrap();
    let next = fs.review_restore(&scope, &ask, [8; 16], NOW).unwrap();
    assert_eq!(next.report.phase, UNCHANGED);
}

#[test]
fn saved_read_cost_by_anchor() {
    use sumi_proto::kura::recovery::*;
    for count in [0, 1000] {
        let mut fs = world().fs;
        let h = home(&mut fs);
        for i in 0..count {
            fs.mkdir(h, &format!("dir{i}"), 0o700, &test(), NOW)
                .unwrap();
            if i % 16 == 15 {
                fs.commit(NOW).unwrap();
            }
        }
        let d = fs.mkdir(h, "nested", 0o700, &test(), NOW).unwrap();
        put(&mut fs, d, "leaf", &test(), b"one").unwrap();
        let (a, _) = point(&mut fs, 21);
        for (anchor, path) in [(h, "nested/leaf"), (d, "leaf")] {
            let mut pin = None;
            let mut q = Browse::history(path);
            q.action = SELECT;
            q.id = a.guid;
            fs.browse(anchor, &test(), &q, &mut pin).unwrap();
            q.action = READ;
            let mut samples = [0; 7];
            for sample in &mut samples {
                let start = std::time::Instant::now();
                for _ in 0..32 {
                    assert_eq!(
                        fs.browse(anchor, &test(), &q, &mut pin).unwrap().data,
                        b"one"
                    );
                }
                *sample = start.elapsed().as_micros();
            }
            samples.sort();
            std::println!("{count} dirs {path} 32 reads us {samples:?}");
        }
    }
}
