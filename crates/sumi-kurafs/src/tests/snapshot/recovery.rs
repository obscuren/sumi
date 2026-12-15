use super::*;
use crate::quota::Limits;
use crate::recovery::*;
fn operation(p: &P, tag: u8) -> [u8; 16] {
    let mut op = [tag; 16];
    op[..8].copy_from_slice(&p.last_commit().to_le_bytes());
    op
}
fn job(p: &P, v: VolId, reader: SnapshotReader, f: ObjId) -> Job {
    Job {
        source: reader,
        dest: v,
        op: operation(p, 87),
        scope: [11; 32],
        intent: [23; 32],
        uid: 501,
        gid: 20,
        now: 3 * S,
        name: b"a".to_vec(),
        mode: REPLACE,
        actions: vec![
            Action::Remove {
                parent: ROOT_OBJ,
                name: b"a".to_vec(),
                expected: f,
            },
            Action::Make {
                parent: Parent::Live(ROOT_OBJ),
                name: b"a".to_vec(),
                source: Some(f),
                kind: ObjKind::File,
                mode: 0o600,
                mtime: S,
            },
        ],
    }
}
#[test]
fn dirty_preimage_survives_reopen_replay_and_second_restore() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.write(v, f, 0, b"old", S).unwrap();
    let a = save(&mut p, v, 11);
    p.write(v, f, 0, b"new", 2 * S).unwrap();
    let rd = p.open_snapshot(a).unwrap();
    let q = job(&p, v, rd, f);
    let start = p.last_commit();
    let expected = p.preview_recovery(&q).unwrap();
    assert_eq!(p.last_commit(), start);
    assert_eq!(p.snapshots(v).unwrap().len(), 1);
    let r = p.restore(&q).unwrap();
    assert_eq!(r, expected);
    assert_ne!(r.undo, [0; 16]);
    let mut p = reopen(p);
    assert_eq!(p.recovery_result(q.op, 501, q.scope).unwrap().unwrap(), r);
    assert!(p.recovery_result(q.op, 502, q.scope).unwrap().is_none());
    assert!(p.recovery_result(q.op, 501, [12; 32]).unwrap().is_none());
    assert_eq!(p.restore(&q).unwrap(), r);
    let mut q = q;
    q.intent = [88; 32];
    assert!(p.restore(&q).is_err());
    let mut buf = [0; 3];
    let g = p.lookup(v, ROOT_OBJ, b"a").unwrap().unwrap();
    assert_ne!(g, f);
    p.read(v, g, 0, &mut buf).unwrap();
    assert_eq!(&buf, b"old");
    let point = p.snapshots(v).unwrap().pop().unwrap();
    assert_eq!(point.id.guid, r.undo);
    let reader = p.open_snapshot(point.id).unwrap();
    p.snapshot_read(&reader, f, 0, &mut buf).unwrap();
    assert_eq!(&buf, b"new");
    let mut undo = job(&p, v, reader, f);
    undo.actions[0] = Action::Remove {
        parent: ROOT_OBJ,
        name: b"a".to_vec(),
        expected: g,
    };
    let r2 = p.restore(&undo).unwrap();
    assert_ne!(r2.undo, r.undo);
    let mut p = reopen(p);
    let g = p.lookup(v, ROOT_OBJ, b"a").unwrap().unwrap();
    p.read(v, g, 0, &mut buf).unwrap();
    assert_eq!(&buf, b"new");
    clean(&mut p, "undo");
}
#[test]
fn sparse_copy_has_no_undo_and_never_clobbers() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    let off = 173 * BLOCK as u64;
    p.write(v, f, off, b"end", S).unwrap();
    let a = save(&mut p, v, 12);
    let rd = p.open_snapshot(a).unwrap();
    let mut q = job(&p, v, rd, f);
    q.mode = COPY;
    q.name = b"b".to_vec();
    q.actions.remove(0);
    if let Action::Make { name, .. } = &mut q.actions[0] {
        *name = b"b".to_vec();
    }
    let r = p.restore(&q).unwrap();
    assert_eq!(r.undo, [0; 16]);
    let g = p.lookup(v, ROOT_OBJ, b"b").unwrap().unwrap();
    assert_eq!(p.file_extents(v, g).unwrap().len(), 1);
    let mut bytes = [0; 3];
    p.read(v, g, off, &mut bytes).unwrap();
    assert_eq!(&bytes, b"end");
    q.op = operation(&p, 97);
    assert_eq!(p.restore(&q), Err(Error::Exists));
    clean(&mut p, "sparse copy");
}

#[test]
fn crash_at_each_file_publication_step() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.write(v, f, 0, b"saved", S).unwrap();
    let a = save(&mut p, v, 11);
    p.write(v, f, 0, b"before", 2 * S).unwrap();
    p.commit(2 * S).unwrap();
    let rd = p.open_snapshot(a).unwrap();
    let q = job(&p, v, rd, f);
    let mut replay = SimDisk::from_image(p.disk_mut().image().to_vec());
    p.disk_mut().start_trace();
    let done = p.restore(&q).unwrap();
    let trace = p.disk_mut().take_trace();
    let mut rng = Rng::new(0x54a9);
    let mut states = [0; 3];
    for step in &trace {
        replay.replay(step);
        let disk = replay.power_cut(&mut rng);
        let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
        let object = p.lookup(v, ROOT_OBJ, b"a").unwrap().unwrap();
        let mut data = [0; 8];
        let n = p.read(v, object, 0, &mut data).unwrap();
        let result = p.recovery_result(q.op, q.uid, q.scope).unwrap();
        if let Some(record) = result {
            let point = p.snapshots(v).unwrap().pop().unwrap();
            assert_eq!(point.id.guid, done.undo);
            let rd = p.open_snapshot(point.id).unwrap();
            let mut old = [0; 6];
            p.snapshot_read(&rd, f, 0, &mut old).unwrap();
            assert_eq!(&old, b"before");
            if record.phase == PREPARED {
                states[1] += 1;
                assert_eq!(&data[..n], b"before");
            } else {
                states[2] += 1;
                assert_eq!(record, done);
                assert_eq!(&data[..n], b"saved");
            }
        } else {
            states[0] += 1;
            assert_eq!(&data[..n], b"before");
        }
        clean(&mut p, "file restore cut");
    }
    assert!(states.iter().all(|n| *n > 0));
    std::println!("file publication states {states:?}");
}
#[test]
fn quota_refusal_preserves_the_dirty_generation() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.write(v, f, 0, b"saved", S).unwrap();
    let a = save(&mut p, v, 11);
    p.write(v, f, 0, b"next", S).unwrap();
    p.commit(S).unwrap();
    let n = p.volume_usage(v, p.last_commit()).unwrap().charged();
    p.set_limits(
        v,
        Limits {
            limit: n,
            warning: 0,
            reserve: 0,
        },
        S,
    )
    .unwrap();
    let rd = p.open_snapshot(a).unwrap();
    let q = job(&p, v, rd, f);
    let before = p.last_commit();
    assert_eq!(p.restore(&q), Err(Error::NoSpace));
    assert_eq!(p.last_commit(), before);
    assert_eq!(p.snapshots(v).unwrap().len(), 1);
    assert!(p.recovery_result(q.op, q.uid, q.scope).unwrap().is_none());
    clean(&mut p, "no quota");
}
#[test]
#[ignore = "explicit recovery capacity qualification"]
fn eight_mib_copy_and_reopen() {
    let mut p = Pool::format(SimDisk::new(256 << 20), &opts(0)).unwrap();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    for index in 0..128 {
        p.write(v, f, index * 65536, &vec![index as u8; 65536], S)
            .unwrap();
        if index % 8 == 7 {
            p.commit(S).unwrap();
        }
    }
    let a = save(&mut p, v, 12);
    let rd = p.open_snapshot(a).unwrap();
    let mut q = job(&p, v, rd, f);
    q.mode = COPY;
    q.name = b"copy".to_vec();
    q.actions.remove(0);
    if let Action::Make { name, .. } = &mut q.actions[0] {
        *name = b"copy".to_vec();
    }
    let started = std::time::Instant::now();
    let r = p.restore(&q).unwrap();
    assert_eq!(r.undo, [0; 16]);
    std::println!("8 MiB publication {:?}", started.elapsed());
    let mut p = reopen(p);
    let g = p.lookup(v, ROOT_OBJ, b"copy").unwrap().unwrap();
    for index in 0..128 {
        let mut b = vec![0; 65536];
        assert_eq!(p.read(v, g, index * 65536, &mut b).unwrap(), b.len());
        assert!(b.iter().all(|&x| x == index as u8));
    }
    clean(&mut p, "eight MiB");
}

#[test]
#[ignore = "explicit recovery capacity qualification"]
fn thousand_entry_publication() {
    let mut p = Pool::format(SimDisk::new(256 << 20), &opts(0)).unwrap();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    let dir = p
        .create(v, ROOT_OBJ, b"folder", ObjKind::Dir, ROOT, S)
        .unwrap();
    let mut actions = vec![Action::Make {
        parent: Parent::Live(ROOT_OBJ),
        name: b"copy".to_vec(),
        kind: ObjKind::Dir,
        source: Some(dir),
        mode: 0o700,
        mtime: S,
    }];
    for i in 0..1000 {
        let name = format!("item-{i}").into_bytes();
        let n = p.create(v, dir, &name, ObjKind::File, ROOT, S).unwrap();
        p.write(v, n, 0, &(i as u64).to_le_bytes(), S).unwrap();
        actions.push(Action::Make {
            parent: Parent::Created(0),
            name,
            source: Some(n),
            kind: ObjKind::File,
            mode: 0o600,
            mtime: S,
        });
        if i % 50 == 49 {
            p.commit(S).unwrap();
        }
    }
    let a = save(&mut p, v, 11);
    let rd = p.open_snapshot(a).unwrap();
    let mut q = job(&p, v, rd, f);
    q.actions = actions;
    q.mode = COPY;
    q.name = b"copy".to_vec();
    let start = std::time::Instant::now();
    p.restore(&q).unwrap();
    std::println!("1000 entries {:?}", start.elapsed());
    let mut p = reopen(p);
    let d = p.lookup(v, ROOT_OBJ, b"copy").unwrap().unwrap();
    for i in 0..1000 {
        let n = p
            .lookup(v, d, format!("item-{i}").as_bytes())
            .unwrap()
            .unwrap();
        let mut b = [0; 8];
        assert_eq!(p.read(v, n, 0, &mut b).unwrap(), 8);
        assert_eq!(u64::from_le_bytes(b), i as u64);
    }
    clean(&mut p, "1000 entries");
}

#[test]
fn nested_publication_cuts_include_undo_and_missing_parents() {
    for mode in [REPLACE, COPY, MERGE] {
        let mut p = fresh();
        let (v, f) = add(&mut p, 1, VolumeKind::File);
        p.write(v, f, 0, b"saved", S).unwrap();
        let a = save(&mut p, v, 11);
        p.write(v, f, 0, b"before", 2 * S).unwrap();
        p.commit(2 * S).unwrap();
        let rd = p.open_snapshot(a).unwrap();
        let mut q = job(&p, v, rd, f);
        q.mode = mode;
        if mode != REPLACE {
            q.actions.clear();
            q.name = b"other".to_vec()
        }
        let name = if mode == REPLACE {
            b"a".as_slice()
        } else {
            b"other".as_slice()
        };
        if mode == REPLACE {
            q.actions.pop();
        }
        for (parent, name) in [
            (Parent::Live(ROOT_OBJ), name),
            (Parent::Created(0), b"nested".as_slice()),
        ] {
            q.actions.push(Action::Make {
                parent,
                name: name.into(),
                source: None,
                kind: ObjKind::Dir,
                mode: 0o700,
                mtime: S,
            });
        }
        q.actions.push(Action::Make {
            parent: Parent::Created(1),
            name: b"child".to_vec(),
            source: Some(f),
            kind: ObjKind::File,
            mode: 0o600,
            mtime: S,
        });
        let mut replay = SimDisk::from_image(p.disk_mut().image().to_vec());
        p.disk_mut().start_trace();
        let result = p.restore(&q).unwrap();
        let trace = p.disk_mut().take_trace();
        let mut rng = Rng::new(0xb194);
        let mut published = 0;
        for step in &trace {
            replay.replay(step);
            let disk = replay.power_cut(&mut rng);
            let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
            let row = p.recovery_result(q.op, q.uid, q.scope).unwrap();
            let root = p.lookup(v, ROOT_OBJ, name).unwrap();
            let mut buf = [0; 6];
            if row.as_ref() == Some(&result) {
                published += 1;
                let d = p.lookup(v, root.unwrap(), b"nested").unwrap().unwrap();
                let g = p.lookup(v, d, b"child").unwrap().unwrap();
                let n = p.read(v, g, 0, &mut buf).unwrap();
                assert_eq!(&buf[..n], b"saved");
                if mode == REPLACE {
                    let point = p.snapshots(v).unwrap().pop().unwrap();
                    assert_eq!(point.id.guid, result.undo);
                    let r = p.open_snapshot(point.id).unwrap();
                    p.snapshot_read(&r, f, 0, &mut buf).unwrap();
                    assert_eq!(&buf, b"before");
                }
            } else {
                assert_eq!(root, (mode == REPLACE).then_some(f));
            }
            if mode != REPLACE || row.as_ref() != Some(&result) {
                p.read(v, f, 0, &mut buf).unwrap();
                assert_eq!(&buf, b"before");
            }
            clean(&mut p, "tree cut");
        }
        assert!(published > 0 && published < trace.len());
        std::println!("tree mode {mode} cuts {}", trace.len());
    }
}
