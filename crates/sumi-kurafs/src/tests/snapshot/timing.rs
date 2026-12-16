use super::*;
const H: u64 = 3_600_000_000_000;
const T: u64 = 1_704_067_200_000_000_000; // 2024-01-01 Monday
fn home(p: &mut P, n: u8) -> VolId {
    p.create_volume(&format!("home/u{n}"), [n; 16], VolumeKind::File, ROOT, T)
        .unwrap()
}
fn sample(p: &mut P, c: &mut Cadence, t: u64, mono: u64) -> Option<Reason> {
    let mut i = (p.last_commit() + 1) * 5;
    p.schedule(c, Some(t), mono, || {
        i += 1;
        Ok(u128::from(i).to_le_bytes())
    })
    .unwrap()
}
#[test]
fn buckets_survive_trim_regression_and_restart() {
    let mut p = fresh();
    let a = home(&mut p, 1);
    let b = home(&mut p, 2);
    let (service, _) = add(&mut p, 3, VolumeKind::Service);
    p.commit(T).unwrap();
    let mut c = Cadence::default();
    for _ in 0..2 {
        assert_eq!(sample(&mut p, &mut c, T, 0), Some(Reason::Created));
    }
    assert_eq!(sample(&mut p, &mut c, T, 0), None);
    let first = p.snapshots(a).unwrap()[0].id;
    p.set_snapshot_hold(
        first,
        HoldToken {
            principal: 42,
            token: [12; 16],
        },
        true,
        T,
    )
    .unwrap();
    let pin = p.open_snapshot(p.snapshots(b).unwrap()[0].id).unwrap();
    assert!(!p.trim_one(T, [39; 16]).unwrap());
    drop(pin);
    assert!(p.trim_one(T, [40; 16]).unwrap());
    let mut p = reopen(p);
    assert!(p.snapshots(b).unwrap().is_empty());
    assert!(p.snapshots(service).unwrap().is_empty());
    assert_eq!(sample(&mut p, &mut c, T, 0), None);
    assert_eq!(sample(&mut p, &mut c, T + H, H), Some(Reason::Created));
    assert!(!p.trim_one(T + H, [41; 16]).unwrap());
    let n = p.notice(0).unwrap();
    assert_eq!(n.reason, Reason::Pressure);
    assert!(p.notice(1).is_none());
    assert!(p.acknowledge(1, n.seq, T).is_err());
    p.acknowledge(0, n.seq, T).unwrap();
    let mut p = reopen(p);
    assert_eq!(p.notice(0), None);
    assert_eq!(sample(&mut p, &mut c, T, H), Some(Reason::Regressed));
    assert_eq!(sample(&mut p, &mut c, T, H), None);
    assert_eq!(sample(&mut p, &mut c, 0, H), Some(Reason::InvalidTime));
    assert_eq!(sample(&mut p, &mut c, T + 2 * H, H), Some(Reason::Resumed));
    assert_eq!(sample(&mut p, &mut c, T + 2 * H, H), Some(Reason::Created));
    let future = T + 24 * H * 200;
    assert_eq!(sample(&mut p, &mut c, future, H), Some(Reason::Jump));
    let mut p = reopen(p);
    let mut c = Cadence::default();
    for _ in 0..2 {
        assert_eq!(sample(&mut p, &mut c, future, 0), Some(Reason::Created));
    }
    assert_eq!(sample(&mut p, &mut c, future, 0), None);
    assert_eq!(
        sample(&mut p, &mut c, future + H, H - 1),
        Some(Reason::Created)
    );
    assert_eq!(sample(&mut p, &mut c, future + H, H), Some(Reason::Resumed));
    assert_eq!(sample(&mut p, &mut c, future + H, H), Some(Reason::Created));
    // The pressure deletion is still in the rewind window.
    assert_eq!(sample(&mut p, &mut c, future + H, H), None);
    for i in 1..=75 {
        p.commit(future + H + i * 31 * S).unwrap();
    }
    let t = future + H + 75 * 31 * S;
    let _ = sample(&mut p, &mut c, t, H + 75 * 31 * S);
    assert_eq!(
        sample(&mut p, &mut c, t, H + 75 * 31 * S),
        Some(Reason::Expired)
    );
    assert!(p.open_snapshot(first).is_ok());
    clean(&mut p, "time and notices");
}
#[test]
fn crash_each_side_of_publication_and_acknowledgement() {
    let mut p = fresh();
    let v = home(&mut p, 1);
    p.commit(T).unwrap();
    let mut cadence = Cadence::default();
    for stage in 0..3 {
        let mut replay = SimDisk::from_image(p.disk_mut().image().to_vec());
        let last = p.last_commit();
        p.disk_mut().start_trace();
        match stage {
            0 => assert_eq!(sample(&mut p, &mut cadence, T, 0), Some(Reason::Created)),
            1 => assert!(p.trim_one(T, [58; 16]).unwrap()),
            _ => p.acknowledge(0, 2, T).unwrap(),
        }
        let final_commit = p.last_commit();
        let steps = p.disk_mut().take_trace();
        for i in 0..=steps.len() {
            let disk = replay.power_cut(&mut Rng::new(0x5a00 + 100 * stage + i as u64));
            let mut q = Pool::open(disk, Mode::ReadWrite).unwrap();
            assert!(q.last_commit() == last || q.last_commit() == final_commit);
            let phase = stage + u64::from(q.last_commit() == final_commit);
            assert_eq!(q.snapshots(v).unwrap().len(), usize::from(phase == 1));
            assert_eq!(q.events_since(0).count(), phase.min(2) as usize);
            assert_eq!(q.notice(0).map(|a| a.seq), (phase == 2).then_some(2));
            if phase > 0 {
                assert_eq!(sample(&mut q, &mut Cadence::default(), T, 0), None);
            }
            if let Some(s) = steps.get(i) {
                replay.replay(s);
            }
        }
    }
}
#[test]
fn clean_cut_never_splits_receipt_notice_or_directory() {
    let mut p = fresh();
    let v = home(&mut p, 1);
    let dir = p
        .create(v, ROOT_OBJ, b"old", ObjKind::Dir, ROOT, T)
        .unwrap();
    let f = p.create(v, dir, b"f", ObjKind::File, ROOT, T).unwrap();
    p.write(v, f, 0, &[7; 8192], T).unwrap();
    let point = save(&mut p, v, 19);
    p.commit(T).unwrap();
    let plan = p.clean_plan(v, "/home/u1/old", None).unwrap();
    let mut op = [17u8; 16];
    op[..8].copy_from_slice(&p.last_commit().to_le_bytes());
    let mut replay = SimDisk::from_image(p.disk_mut().image().to_vec());
    p.disk_mut().start_trace();
    let result = p
        .apply_management(op, 1 << 32, b"args", Edit::Clean(&plan), T)
        .unwrap();
    let steps = p.disk_mut().take_trace();
    for i in 0..=steps.len() {
        let disk = replay.power_cut(&mut Rng::new(0x5ca0 + i as u64));
        let mut q = Pool::open(disk, Mode::ReadWrite).unwrap();
        let done = q.last_commit() >= result.commit;
        assert_eq!(
            q.outcome(op, 1 << 32, b"args").unwrap(),
            done.then_some(result)
        );
        assert_eq!(q.notice(0).is_some(), done);
        assert_eq!(
            q.lookup(v, ROOT_OBJ, b"old").unwrap(),
            (!done).then_some(dir)
        );
        if !done {
            assert_eq!(q.lookup(v, dir, b"f").unwrap(), Some(f));
        }
        let saved = q.open_snapshot(point).unwrap();
        let mut bytes = [0; 8192];
        assert_eq!(q.snapshot_read(&saved, f, 0, &mut bytes).unwrap(), 8192);
        assert_eq!(bytes, [7; 8192]);
        if let Some(s) = steps.get(i) {
            replay.replay(s);
        }
    }
}
#[test]
fn cleaning_cannot_spend_an_unavailable_reservation() {
    let mut p = fresh();
    let v = home(&mut p, 1);
    let dir = p
        .create(v, ROOT_OBJ, b"old", ObjKind::Dir, ROOT, T)
        .unwrap();
    for i in 0..95 {
        p.create(v, dir, format!("f{i}").as_bytes(), ObjKind::File, ROOT, T)
            .unwrap();
        if i % 10 == 0 {
            p.commit(T).unwrap();
        }
    }
    p.commit(T).unwrap();
    let plan = p.clean_plan(v, "/home/u1/old", None).unwrap();
    let mut op = [18u8; 16];
    op[..8].copy_from_slice(&p.last_commit().to_le_bytes());
    let before = p.last_commit();
    assert_eq!(
        p.apply_management(op, 1 << 32, b"large", Edit::Clean(&plan), T),
        Err(Error::NoSpace)
    );
    assert!(!p.dirty());
    assert_eq!(p.last_commit(), before);
    assert!(p.notice(0).is_none());
    for i in 0..95 {
        assert!(
            p.lookup(v, dir, format!("f{i}").as_bytes())
                .unwrap()
                .is_some()
        );
    }
    clean(&mut p, "atomic refusal");
}
#[test]
fn same_generation_clean_can_reopen_every_drain() {
    let mut p = fresh();
    let v = home(&mut p, 1);
    p.commit(T).unwrap();
    let f = p.create(v, ROOT_OBJ, b"f", ObjKind::File, ROOT, T).unwrap();
    p.write(v, f, 0, &[1; 8192], T).unwrap();
    let survivor = save(&mut p, v, 17);
    let mut c = Cadence::default();
    for i in 1..=4 {
        p.write(v, f, 0, &[i as u8; 8192], T).unwrap();
        p.commit(T).unwrap();
        assert_eq!(
            sample(&mut p, &mut c, T + i * H, i * H),
            Some(Reason::Created)
        );
    }
    p.write(v, f, 0, &[9; 8192], T).unwrap();
    p.commit(T).unwrap();
    let plan = p.clean_plan(v, "home/u1", Some(u64::MAX)).unwrap();
    let mut op = [21u8; 16];
    op[..8].copy_from_slice(&p.last_commit().to_le_bytes());
    let mut replay = SimDisk::from_image(p.disk_mut().image().to_vec());
    p.disk_mut().start_trace();
    let result = p
        .apply_management(op, 1 << 32, b"cuts", Edit::Clean(&plan), T)
        .unwrap();
    let steps = p.disk_mut().take_trace();
    for i in 0..=steps.len() {
        let disk = replay.power_cut(&mut Rng::new(0x5da0 + i as u64));
        let q = Pool::open(disk, Mode::ReadWrite).unwrap();
        let done = q.last_commit() >= result.commit;
        assert_eq!(q.snapshots(v).unwrap().len(), if done { 1 } else { 5 });
        assert_eq!(q.notice(0).is_some(), done);
        if let Some(s) = steps.get(i) {
            replay.replay(s);
        }
    }
    for _ in 0..128 {
        let mut next = reopen(p);
        clean(&mut next, "simultaneous automatic tombstones");
        let r = next.open_snapshot(survivor).unwrap();
        let mut b = [0; 8192];
        next.snapshot_read(&r, f, 0, &mut b).unwrap();
        assert_eq!(b, [1; 8192]);
        drop(r);
        if !next.has_background_work() {
            return;
        }
        next.history.batch = Some(1);
        next.commit(T).unwrap();
        p = next;
    }
    panic!("did not finish");
}
#[test]
fn updater_has_one_cut_and_no_service() {
    let mut p = fresh();
    for (i, name) in ["sys", "usr", "applications", "etc", "service/private"]
        .iter()
        .enumerate()
    {
        let kind = match i {
            0 => VolumeKind::Sealed,
            4 => VolumeKind::Service,
            _ => VolumeKind::File,
        };
        p.create_volume(name, [i as u8 + 1; 16], kind, ROOT, T)
            .unwrap();
    }
    let mut n = 20;
    let saved = p
        .before_update(500, [29; 16], Some(T), || {
            n += 1;
            Ok([n; 16])
        })
        .unwrap();
    assert_eq!(saved.members.len(), 4);
    let mut p = reopen(p);
    for id in saved.members {
        let s = &p.snapshots(id.volume).unwrap()[0];
        assert_eq!(s.cut, saved.cut);
        assert_eq!(s.kind, SnapshotKind::Protected);
        assert_eq!(
            p.remove_snapshot(id, 500, [45; 16], T),
            Err(Error::ReadOnly)
        );
    }
    clean(&mut p, "time and notices");
}
#[test]
fn flood_stops_before_the_freeing_reserve() {
    let mut p = fresh();
    home(&mut p, 1);
    p.commit(T).unwrap();
    let mut full = false;
    for i in 0..10_000 {
        let r = p.diagnostic(
            if i % 2 == 0 {
                Reason::NoRoom
            } else {
                Reason::Damage
            },
            T + i,
        );
        if r == Err(Error::NoSpace) {
            full = true;
            break;
        }
        r.unwrap();
    }
    assert!(full);
    assert!(!p.dirty());
    assert!(!p.is_failed());
    let mut p = reopen(p);
    clean(&mut p, "diagnostic flood");
}
#[test]
fn notice_survives_ring_wrap() {
    let mut p = Pool::format(SimDisk::new(256 << 20), &opts(T)).unwrap();
    home(&mut p, 1);
    p.commit(T).unwrap();
    sample(&mut p, &mut Cadence::default(), T, 0);
    p.trim_one(T, [42; 16]).unwrap();
    let n = p.notice(0).unwrap();
    let (a, b) = p.event_range();
    let raw = p.event_read(a, b, 0, 2048).unwrap();
    assert_eq!(raw.len(), 512);
    assert_eq!(p.event_read(a, b, 248, 20).unwrap(), raw[248..268]);
    assert!(std::str::from_utf8(&raw).unwrap().contains("op=Pressure"));
    for i in 0..10001 {
        p.diagnostic(
            if i % 2 == 0 {
                Reason::NoRoom
            } else {
                Reason::Damage
            },
            T + i * 31 * S,
        )
        .unwrap_or_else(|e| panic!("event {i} {e:?} {:?}", p.usage()));
    }
    let mut p = reopen(p);
    assert_eq!(p.notice(0), Some(n));
    assert_eq!(p.event_read(a, b, 0, 100), Err(Error::Busy));
    assert_eq!(p.events_since(0).count(), 10000);
    assert_eq!(p.events_since(0).next().unwrap().seq, n.seq + 2);
    p.diagnostic(Reason::NoRoom, T + 10000 * 31 * S + 1)
        .unwrap();
    assert_eq!(p.dropped_diagnostics(), 1);
    p.acknowledge(0, n.seq, T).unwrap();
    let mut p = reopen(p);
    assert!(p.notice(0).is_none());
    clean(&mut p, "time and notices");
}
