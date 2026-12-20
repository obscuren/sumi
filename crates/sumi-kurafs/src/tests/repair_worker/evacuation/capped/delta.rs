use super::*;

const RESERVE: u64 = 128 * PAGE;

fn fixture(target: u8) -> (Pool<SimDisk>, VolId, ObjId) {
    let mut pool = Pool::format(SimDisk::new(MIN_POOL_BYTES), &opts(0)).unwrap();
    let v = pool
        .create_volume("v", [3; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let file = pool
        .create(v, ROOT_OBJ, b"file", ObjKind::File, ROOT, S)
        .unwrap();
    pool.commit(S).unwrap();
    if target == 1 {
        pool.set_copy_policy(v, pool.copy_policy(v).unwrap(), 2, false, S)
            .unwrap();
    }
    pool.write(v, file, 0, &CONTENT, S).unwrap();
    pool.commit(S).unwrap();
    pool.set_limits(
        v,
        Limits {
            limit: RESERVE,
            reserve: RESERVE,
            warning: 0,
        },
        S,
    )
    .unwrap();
    (pool, v, file)
}

#[test]
fn projected_guarantee_matches_recount_for_clones_and_history_in_both_directions() {
    for target in [1, 2] {
        for kind in [SnapshotKind::Manual, SnapshotKind::Automatic] {
            let (mut pool, v, file) = fixture(target);
            let clone = pool
                .clone_file(v, file, ROOT_OBJ, b"clone", ROOT, S)
                .unwrap();
            pool.set_copy_policy(v, pool.copy_policy(v).unwrap(), target, target == 1, S)
                .unwrap();
            let saved = pool
                .create_snapshot_set(
                    SnapshotRequest {
                        members: &[v],
                        principal: 7,
                        set: [6; 16],
                        kind,
                        label: b"",
                        utc_ns: Some(S),
                        bucket: u64::from(kind == SnapshotKind::Automatic),
                    },
                    S,
                    || Ok([7; 16]),
                )
                .unwrap()
                .members[0];
            for (obj, shared) in [(file, true), (clone, false)] {
                let (from, count) = pool.file_reference(v, obj, 0).unwrap().unwrap();
                assert_eq!(count > 1, shared);
                let profile = pool.data_kind(v).unwrap();
                let prior = pool.measure(v).unwrap().charged();
                pool.disk_mut().start_attempts();
                let charge = pool
                    .project_conversion(v, prior, from, shared, |trial| {
                        trial.replace_extent(v, obj, 0, from, profile, &CONTENT)
                    })
                    .unwrap();
                reads_only(&pool.disk_mut().take_attempts());
                pool.publish_verified(None, Some(charge), |trial| {
                    let to = trial.replace_extent(v, obj, 0, from, profile, &CONTENT)?;
                    Ok(Some((to, CONTENT.to_vec())))
                })
                .unwrap();
                let after = pool.measure(v).unwrap();
                assert!(after.charged() < RESERVE);
                let expected = (RESERVE - after.charged()).div_ceil(PAGE) * PAGE;
                let current = pool.last_commit();
                assert_eq!(pool.capacity(current).unwrap().guarantees, expected);
                pool = Pool::open(pool.into_disk(), Mode::ReadWrite).unwrap();
                assert_eq!(pool.capacity(current).unwrap().guarantees, expected);
            }
            let reader = pool.open_snapshot(saved).unwrap();
            let mut buf = [0; BLOCK];
            for obj in [file, clone] {
                assert_eq!(pool.snapshot_read(&reader, obj, 0, &mut buf), Ok(BLOCK));
                assert_eq!(buf, CONTENT);
            }
            assert!(pool.check().unwrap().is_clean());
        }
    }
}

#[test]
fn conversion_charge_rejects_wrong_holders_and_publication_after_unrelated_commit() {
    let (mut pool, v, file) = fixture(2);
    pool.set_copy_policy(v, pool.copy_policy(v).unwrap(), 2, false, S)
        .unwrap();
    let (from, _) = pool.file_reference(v, file, 0).unwrap().unwrap();
    let prior = pool.measure(v).unwrap().charged();
    let profile = pool.data_kind(v).unwrap();
    let replace = |trial: &mut Pool<crate::quota::Trial<'_>>| {
        trial.replace_extent(v, file, 0, from, profile, &CONTENT)
    };
    pool.disk_mut().start_attempts();
    assert!(
        pool.project_conversion(v, prior, from, true, replace)
            .is_err()
    );
    let charge = pool
        .project_conversion(v, prior, from, false, replace)
        .unwrap();
    reads_only(&pool.disk_mut().take_attempts());
    pool.create_volume("other", [10; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    pool.commit(S).unwrap();
    pool.disk_mut().start_attempts();
    assert_eq!(
        pool.publish_verified(None, Some(charge), |trial| {
            Ok(Some((replace(trial)?, CONTENT.to_vec())))
        }),
        Err(Error::Busy)
    );
    reads_only(&pool.disk_mut().take_attempts());
    assert_eq!(pool.file_reference(v, file, 0), Ok(Some((from, 1))));
}
