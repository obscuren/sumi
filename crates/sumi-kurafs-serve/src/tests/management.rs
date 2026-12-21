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
fn purge_is_privileged_stale_safe_and_replayable() {
    let World { mut fs, .. } = world();
    let d = fs.volume_root("home/test").unwrap();
    put(&mut fs, d, "old", &test(), b"secret").unwrap();
    fs.commit(NOW).unwrap();
    let save = change(&fs, Op::Save, "");
    fs.personal(1000, &save, NOW).unwrap();
    let q = change(&fs, Op::Purge, "/home/test/old");
    assert!(fs.personal(1000, &q, NOW).is_err());
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    assert!(a.preview().0.contains("ALL users"));
    put(&mut fs, d, "side", &test(), b"outside").unwrap();
    assert_eq!(fs.consume(a, &stamp(), &q, NOW, 1), Err(BUSY));
    fs.commit(NOW).unwrap();
    let q = change(&fs, Op::Purge, "/home/test/old");
    let a = fs.prepare(grant(&q), NOW, 2).unwrap();
    let mut thief = stamp();
    thief.pid += 1;
    assert!(fs.consume(a, &thief, &q, NOW, 3).is_err());
    let a = fs.prepare(grant(&q), NOW, 4).unwrap();
    let answer = fs.consume(a, &stamp(), &q, NOW, 5).unwrap();
    let mut fs = reopen(fs);
    assert!(fs.lookup(d, "old", &test()).is_err());
    assert!(fs.lookup(d, "side", &test()).is_ok());
    assert_eq!(
        fs.pool().notice(1000).unwrap().reason,
        sumi_kurafs::Reason::Purge
    );
    put(&mut fs, d, "old", &test(), b"new").unwrap();
    fs.commit(NOW).unwrap();
    let a = fs.prepare(grant(&q), NOW, 6).unwrap();
    assert_eq!(fs.consume(a, &stamp(), &q, NOW, 7).unwrap(), answer);
    assert!(fs.lookup(d, "old", &test()).is_ok());
}
#[test]
fn approved_live_clean_is_exact_even_after_a_lost_reply() {
    let World { mut fs, .. } = world();
    let d = fs.volume_root("home/test").unwrap();
    let dir = fs.mkdir(d, "old", 0o777, &test(), NOW).unwrap();
    fs.set_mode(Node::Homes, "test", 0o755, &test(), NOW)
        .unwrap();
    fs.set_mode(d, "old", 0o1777, &test(), NOW).unwrap();
    put(&mut fs, dir, "other", &guest(), b"1234").unwrap();
    put(&mut fs, dir, "own", &test(), b"567").unwrap();
    put(&mut fs, d, "keep", &test(), b"k").unwrap();
    fs.commit(NOW).unwrap();
    let save = change(&fs, Op::Save, "");
    fs.personal(1000, &save, NOW).unwrap();
    let q = change(&fs, Op::Clean, "/home/test/old");
    assert!(fs.personal(1000, &q, NOW).is_err());
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    let text = a.preview().0;
    assert!(
        text.contains("tree")
            && text.contains("3 items")
            && text.contains("7 B")
            && text.contains("1000,1001"),
        "{text}"
    );
    let mut thief = stamp();
    thief.pid += 1;
    assert!(fs.consume(a, &thief, &q, NOW, 1).is_err());
    let a = fs.prepare(grant(&q), NOW, 1).unwrap();
    let duplicate = fs.prepare(grant(&q), NOW, 1).unwrap();
    let answer = fs.consume(a, &stamp(), &q, NOW, 2).unwrap();
    assert!(fs.consume(duplicate, &stamp(), &q, NOW, 3).is_err());
    let mut fs = reopen(fs);
    for uid in [1000, 1001] {
        let n = fs.pool().notice(uid).unwrap();
        assert_eq!(n.reason, sumi_kurafs::Reason::CleanFile);
        let detail = fs.pool().notice_detail(uid, n.seq);
        if uid == 1000 {
            assert_eq!(detail, q.volume);
        } else {
            assert_eq!(detail, "");
        }
    }
    assert_eq!(fs.pool().notice(0), None);
    assert!(fs.lookup(d, "old", &test()).is_err());
    let history = fs.lookup(d, ".versions", &test()).unwrap();
    let old = fs.read_dir(history, &test(), 0, 4096).unwrap().0;
    assert!(
        fs.lookup(d, &std::format!(".versions/{}/old/own", old[0].0), &test())
            .is_ok()
    );
    assert!(fs.lookup(d, "keep", &test()).is_ok());
    let replacement = put(&mut fs, d, "old", &test(), b"new").unwrap();
    fs.commit(NOW).unwrap();
    let again = fs.prepare(grant(&q), NOW, 4).unwrap();
    assert_eq!(fs.consume(again, &stamp(), &q, NOW, 5).unwrap(), answer);
    assert_eq!(read_all(&mut fs, replacement), b"new");
    assert!(fs.pool_mut().check().unwrap().is_clean());
}
#[test]
fn clean_does_not_follow_rename_replacement_or_late_descendant() {
    let mut fs = world().fs;
    let d = fs.volume_root("home/test").unwrap();
    let child = fs.mkdir(d, "old", 0o700, &test(), NOW).unwrap();
    fs.commit(NOW).unwrap();
    let q = change(&fs, Op::Clean, "/home/test/old");
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    put(&mut fs, child, "late", &test(), b"late").unwrap();
    assert_eq!(fs.consume(a, &stamp(), &q, NOW, 1), Err(BUSY));
    fs.commit(NOW).unwrap();
    let q = change(&fs, Op::Clean, "/home/test/old");
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    fs.rename(d, "old", "moved", &test(), NOW).unwrap();
    let new = put(&mut fs, d, "old", &test(), b"new").unwrap();
    fs.commit(NOW).unwrap();
    assert_eq!(fs.consume(a, &stamp(), &q, NOW, 1), Err(BUSY));
    assert_eq!(read_all(&mut fs, new), b"new");
    assert!(fs.lookup(d, "moved/late", &test()).is_ok());
    assert!(fs.pool().notice(1000).is_none());
    for path in [
        "/home/test",
        "/home/test/.versions/f",
        "/home/test/../guest/a",
        "/sys/bin/fude",
        "/home/test/a:b",
    ] {
        let q = change(&fs, Op::Clean, path);
        assert!(fs.prepare(grant(&q), NOW, 0).is_err(), "{path}");
    }
}
#[test]
fn clean_points_bind_exact_members_and_exclusive_midnight() {
    use sumi_kurafs::{HoldToken, SnapshotKind, SnapshotRequest};
    let mut fs = world().fs;
    let d = fs.volume_root("home/test").unwrap();
    let v = fs.pool_mut().volume("home/test").unwrap().unwrap();
    let file = put(&mut fs, d, "old", &test(), &[2; 8192]).unwrap();
    let cut = sumi_proto::kura::cutoff(20240229).unwrap();
    assert_eq!(cut, 1_709_164_800_000_000_000);
    let mut ids = Vec::new();
    for i in 1u8..=6 {
        let s = fs
            .pool_mut()
            .create_snapshot_set(
                SnapshotRequest {
                    principal: 500,
                    members: &[v],
                    set: [i + 40; 16],
                    utc_ns: Some(cut - 5 + u64::from(i)),
                    kind: if i == 1 {
                        SnapshotKind::Manual
                    } else {
                        SnapshotKind::Automatic
                    },
                    bucket: 0,
                    label: b"",
                },
                NOW,
                || Ok([i + 60; 16]),
            )
            .unwrap();
        ids.push(s.members[0]);
        fs.write(file, 0, &[i; 8192], NOW).unwrap();
    }
    fs.commit(NOW).unwrap();
    let mut q = change(&fs, Op::Trim, "home/test");
    q.value = 20240229;
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    assert!(a.preview().0.contains("3 automatic"));
    let r = fs.pool_mut().open_snapshot(ids[1]).unwrap();
    assert_eq!(fs.consume(a, &stamp(), &q, NOW, 1), Err(BUSY));
    drop(r);
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    fs.pool_mut()
        .set_snapshot_hold(
            ids[3],
            HoldToken {
                principal: 1000,
                token: [111; 16],
            },
            true,
            NOW,
        )
        .unwrap();
    assert_eq!(fs.consume(a, &stamp(), &q, NOW, 1), Err(BUSY));
    q.revision = fs.pool().last_commit();
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    assert!(a.preview().0.contains("2 automatic"));
    fs.consume(a, &stamp(), &q, NOW, 1).unwrap();
    let mut fs = reopen(fs);
    while fs.pool().has_background_work() {
        fs.commit(NOW).unwrap();
    }
    assert_eq!(
        fs.pool()
            .snapshots(v)
            .unwrap()
            .iter()
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        [ids[0], ids[3], ids[4], ids[5]]
    );
    assert_eq!(fs.pool().notice(1000).unwrap().number, 2);
    assert!(fs.pool_mut().check().unwrap().is_clean());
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

/// Keep the specific removal refusal after approval (6G-R). Before
/// approval the same BUSY is retryable and carries no such explanation.
#[test]
fn saved_versions_refuse_an_approved_volume_removal_without_publishing() {
    let (mut fs, _) = approvable(Op::Remove);
    let name = "data/docs";
    let save = change(&fs, Op::Save, name);
    let a = fs.prepare(grant(&save), NOW, 0).unwrap();
    fs.consume(a, &stamp(), &save, NOW, 1).unwrap();
    let before = fs.pool().last_commit();
    let remove = change(&fs, Op::Remove, name);
    let a = fs.prepare(grant(&remove), NOW, 2).unwrap();
    assert_eq!(fs.consume(a, &stamp(), &remove, NOW, 3), Err(BUSY));
    assert_eq!(fs.pool().last_commit(), before);
    assert!(fs.volume_root(name).is_ok());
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

/// An approval's lifetime (`management::TTL`).
const APPROVAL_TTL: u64 = 120_000_000_000;

/// KuraFS 6G-R (the `login-persist` boot of the first AArch64 guest run): a background
/// publication between privd's prepare (before its password box) and the consume (after it)
/// breaks an approved `kura clean` with `BUSY`, because the approval binds the commit it was
/// prepared at; the first scrub of a pool with no scrub record (6H) is one such publication.
/// So a clean approval holds background work until its expiry (`Approval::holds_background`,
/// which `kurafsd`'s hold asks), and with nothing published meanwhile it applies.
#[test]
fn a_scrub_between_prepare_and_consume_breaks_a_clean_so_the_clean_holds_it() {
    let World { mut fs, .. } = world();
    let d = fs.volume_root("home/test").unwrap();
    let dir = fs.mkdir(d, "old", 0o755, &test(), NOW).unwrap();
    put(&mut fs, dir, "temp", &test(), b"expired").unwrap();
    fs.commit(NOW).unwrap();
    let q = change(&fs, Op::Clean, "/home/test/old");
    assert!(fs.personal(1000, &q, NOW).is_err());
    let a = fs.prepare(grant(&q), NOW, 0).unwrap();
    assert_eq!(a.holds_background(1), Some(APPROVAL_TTL));
    // Unheld, the first scrub starts while the box is up: one maintenance publication.
    assert!(fs.pool().scrub_status().is_none());
    let before = fs.pool().last_commit();
    fs.pool_mut().start_scrub([0x5c; 16], NOW).unwrap();
    assert!(fs.pool().last_commit() > before);
    assert_eq!(fs.consume(a, &stamp(), &q, NOW, 1), Err(BUSY));
    assert!(fs.lookup(d, "old", &test()).is_ok(), "nothing was removed");
    // Held (nothing published between prepare and consume), the same request applies.
    let q = change(&fs, Op::Clean, "/home/test/old");
    let a = fs.prepare(grant(&q), NOW, 2).unwrap();
    assert_eq!(a.holds_background(3), Some(2 + APPROVAL_TTL));
    fs.consume(a, &stamp(), &q, NOW, 3).unwrap();
    assert!(fs.lookup(d, "old", &test()).is_err());
}

/// A world with a file `/home/test/old` in a saved point (and an automatic cut for a trim), and
/// a request of `op` that `prepare` approves for uid 1000 (an administrator's request where it is someone else's volume).
fn approvable(op: Op) -> (Fs<SimDisk>, Request) {
    let World { mut fs, .. } = world();
    let d = fs.volume_root("home/test").unwrap();
    put(&mut fs, d, "old", &test(), b"old").unwrap();
    fs.commit(NOW).unwrap();
    fs.personal(1000, &change(&fs, Op::Save, ""), NOW).unwrap();
    if op == Op::Trim {
        // An automatic cut to trim.
        let v = fs.pool_mut().volume("home/test").unwrap().unwrap();
        fs.pool_mut()
            .create_snapshot_set(
                sumi_kurafs::SnapshotRequest {
                    principal: 500,
                    members: &[v],
                    set: [41; 16],
                    utc_ns: Some(NOW),
                    kind: sumi_kurafs::SnapshotKind::Automatic,
                    bucket: 0,
                    label: b"",
                },
                NOW,
                || Ok([61; 16]),
            )
            .unwrap();
        fs.commit(NOW).unwrap();
    }
    if matches!(op, Op::Limit | Op::Reserve | Op::Remove) {
        let create = change(&fs, Op::Create, "data/docs");
        let a = fs.prepare(grant(&create), NOW, 0).unwrap();
        fs.consume(a, &stamp(), &create, NOW, 1).unwrap();
    }
    let mut q = change(&fs, op, "");
    match op {
        Op::PoolStatus => q = Request::new(op),
        Op::Clean | Op::Purge => q.volume = "/home/test/old".into(),
        Op::Trim => q.volume = "home/test".into(),
        Op::Quota => {
            q.volume = "home/guest".into();
            q.value = 4 << 20;
        }
        Op::Create | Op::Remove => q.volume = "data/docs".into(),
        Op::Limit | Op::Reserve => {
            q.volume = "data/docs".into();
            q.value = 4 << 20;
        }
        Op::Drop | Op::Info => q.value = 1,
        Op::Usage => q.volume = "home/guest".into(),
        _ => {}
    }
    if !op.changes() {
        q.nonce = 0;
    }
    (fs, q)
}

/// KuraFS 6G-R, per operation family: every approval `prepare` gives binds the commit it was
/// prepared at, so a background publication (a scrub's start) before its consume answers
/// `BUSY`, and so every one holds background work, until its expiry and not from then on:
/// maintenance (the administrator's report), a clean, a trim of automatic cuts or a purge, a
/// quota, a volume's creation, limit, reserve or removal, a snapshot's save or drop, and an approved read (usage, a
/// snapshot's information, the snapshot list, the volume list).
#[test]
fn every_approval_binds_its_commit_and_holds_background_work() {
    let ops = [
        Op::PoolStatus,
        Op::Clean,
        Op::Trim,
        Op::Purge,
        Op::Quota,
        Op::Create,
        Op::Limit,
        Op::Reserve,
        Op::Remove,
        Op::Save,
        Op::Drop,
        Op::Usage,
        Op::Info,
        Op::Points,
        Op::Volumes,
    ];
    for op in ops {
        let (mut fs, q) = approvable(op);
        let a = fs
            .prepare(grant(&q), NOW, 10)
            .unwrap_or_else(|e| panic!("{op:?}: {e}"));
        assert_eq!(a.holds_background(10), Some(10 + APPROVAL_TTL), "{op:?}");
        assert_eq!(
            a.holds_background(9 + APPROVAL_TTL),
            Some(10 + APPROVAL_TTL),
            "{op:?}"
        );
        assert_eq!(
            a.holds_background(10 + APPROVAL_TTL),
            None,
            "{op:?}: expired"
        );
        let before = fs.pool().last_commit();
        let started = fs.pool_mut().start_scrub([0x5c; 16], NOW);
        assert!(started.is_ok(), "{op:?}: {started:?}");
        assert!(fs.pool().last_commit() > before, "{op:?}");
        let at = crate::Clocks {
            now: NOW,
            wall: NOW,
            clock: 11,
        };
        assert_eq!(
            fs.consume_with(a, &stamp(), &q, at, None),
            Err(BUSY),
            "{op:?}: bound to its commit"
        );
        // With nothing published meanwhile, the same approval is consumed.
        let (mut fs, q) = approvable(op);
        let a = fs.prepare(grant(&q), NOW, 10).unwrap();
        let done = fs.consume_with(a, &stamp(), &q, at, None);
        assert!(done.is_ok(), "{op:?}: {done:?}");
    }
}
