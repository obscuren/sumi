use super::*;
use crate::{
    BLOCK, FormatOptions, MIN_POOL_BYTES, Mode, ObjKind, Owner, ROOT_OBJ, VolumeKind,
    ring::{recent_pos, slot_block},
    sim::{Attempt, Rng, SimDisk, Step},
};
use ConversionAction::{Cancel, Pause, Resume};

type P = Pool<SimDisk>;
const OWNER: Owner = Owner {
    uid: 7,
    gid: 7,
    mode: 0o700,
};
const OP: Guid = [9; 16];
const PAGE: u64 = BLOCK as u64;

fn add_volume(p: &mut P, name: &str, uuid: Guid) -> (VolId, ObjId) {
    let v = p
        .create_volume(name, uuid, VolumeKind::File, OWNER, 2)
        .unwrap();
    let f = p
        .create(v, ROOT_OBJ, b"record", ObjKind::File, OWNER, 2)
        .unwrap();
    p.write(v, f, 0, &[7; BLOCK], 2).unwrap();
    p.commit(2).unwrap();
    p.set_copy_policy(v, p.copy_policy(v).unwrap(), 2, false, 3)
        .unwrap();
    (v, f)
}

fn fresh() -> (P, VolId, ObjId) {
    let mut p = Pool::format(
        SimDisk::new(MIN_POOL_BYTES),
        &FormatOptions {
            pool_uuid: [1; 16],
            device_uuid: [2; 16],
            install_uuid: [0x49; 16],
            now_ns: 1,
        },
    )
    .unwrap();
    let (v, f) = add_volume(&mut p, "home/a", [3; 16]);
    (p, v, f)
}

fn start(p: &mut P, v: VolId) -> Conversion {
    let view = p.preview_conversion(v).unwrap();
    p.start_conversion(v, &view, OP, false, 4).unwrap()
}

#[test]
fn active_volume_identity_cannot_be_aliased() {
    let (mut p, v, _) = fresh();
    let job = start(&mut p, v);
    unchanged(&mut p, v, |p| {
        assert_eq!(p.remove_volume(v), Err(Error::Busy));
        assert_eq!(p.prepare_home(v, OWNER.uid, 5), Err(Error::Busy));
        assert_eq!(
            p.create_volume("alias", job.volume, VolumeKind::File, OWNER, 5),
            Err(Error::Invalid)
        );
    });
    let p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert_eq!(p.conversion(v), Ok(Some(job)));
}

fn unchanged(p: &mut P, v: VolId, actions: impl FnOnce(&mut P)) {
    let state = |p: &P| {
        (
            p.last_commit(),
            p.conversion(v),
            p.copy_policy(v),
            p.store.space().reserved(),
        )
    };
    let before = state(p);
    p.disk_mut().start_attempts();
    actions(p);
    assert_eq!(state(p), before);
    assert!(
        p.disk_mut()
            .take_attempts()
            .iter()
            .all(|op| matches!(op, Attempt::Read(..)))
    );
}

#[test]
fn start_binds_selection_policy_and_distinct_active_operation() {
    let (mut p, v, _) = fresh();
    let stale = p.preview_conversion(v).unwrap();
    let (other, _) = add_volume(&mut p, "b", [4; 16]);
    let current = p.preview_conversion(v).unwrap();
    let mut altered = current.clone();
    altered.policy.generation += 1;
    unchanged(&mut p, v, |p| {
        for preview in [&stale, &altered] {
            assert_eq!(
                p.start_conversion(v, preview, OP, true, 4),
                Err(Error::Busy)
            );
        }
        assert_eq!(
            p.start_conversion(v, &current, [0; 16], true, 4),
            Err(Error::Invalid)
        );
    });
    let job = start(&mut p, v);
    assert_eq!(job.root, cut_digest(&current.cut));
    assert_eq!(job.started, p.last_commit());
    assert_eq!(
        (job.operation, job.pool, job.volume),
        (OP, p.uuid(), [3; 16])
    );
    assert_eq!((job.copies, job.generation), (2, 2));
    assert_eq!(
        (job.object, job.offset, job.extents, job.bytes, job.paused),
        (ObjId(0), 0, 0, 0, false)
    );
    let view = p.preview_conversion(other).unwrap();
    unchanged(&mut p, other, |p| {
        assert_eq!(
            p.start_conversion(other, &view, OP, false, 5),
            Err(Error::Invalid)
        );
        assert_eq!(
            p.control_conversion(other, job, Cancel, 5),
            Err(Error::Busy)
        );
        assert_eq!(
            p.start_conversion(v, &current, [8; 16], false, 5),
            Err(Error::Busy)
        );
    });
    let second = p.start_conversion(other, &view, [8; 16], false, 5).unwrap();
    let p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert_eq!(p.conversion(v), Ok(Some(job)));
    assert_eq!(p.conversion(other), Ok(Some(second)));
}

#[test]
fn check_and_reopen_reject_jobs_bound_to_foreign_or_stale_identities() {
    // Replace a job with another well-formed record through the tree so
    // both metadata copies have good checksums. Only the bindings are bad.
    let (mut p, v, _) = fresh();
    let (other, _) = add_volume(&mut p, "b", [4; 16]);
    let job = start(&mut p, v);
    let view = p.preview_conversion(other).unwrap();
    let second = p.start_conversion(other, &view, [8; 16], false, 5).unwrap();
    let disk = p.into_disk();
    for bad in [
        Conversion {
            generation: job.generation - 1,
            ..job
        },
        Conversion { copies: 1, ..job },
        Conversion {
            pool: [7; 16],
            ..job
        },
        Conversion {
            volume: [7; 16],
            ..job
        },
        Conversion {
            operation: second.operation,
            ..job
        },
    ] {
        let image = SimDisk::from_image(disk.image().to_vec());
        let mut p = Pool::open(image, Mode::ReadWrite).unwrap();
        p.pool_tree
            .insert(
                &mut p.cache,
                &mut p.store,
                Conversion::key(v),
                &bad.encode().unwrap(),
            )
            .unwrap();
        p.commit(6).unwrap();
        assert!(!p.check().unwrap().is_clean());
        assert!(matches!(
            Pool::open(p.into_disk(), Mode::ReadWrite),
            Err(crate::OpenError::Damaged(_))
        ));
    }
}

#[test]
fn reduction_needs_its_own_confirmation_and_an_actual_mismatch() {
    let (mut p, v, f) = fresh();
    p.write(v, f, 0, &[8; BLOCK], 4).unwrap();
    p.commit(4).unwrap();
    let same = p.preview_conversion(v).unwrap();
    assert_eq!(same.remaining_extents, 0);
    unchanged(&mut p, v, |p| {
        assert_eq!(
            p.start_conversion(v, &same, OP, true, 5),
            Err(Error::Invalid)
        )
    });
    p.set_copy_policy(v, same.policy, 1, true, 5).unwrap();
    let down = p.preview_conversion(v).unwrap();
    assert_eq!(down.remaining_extents, 1);
    unchanged(&mut p, v, |p| {
        assert_eq!(
            p.start_conversion(v, &down, OP, false, 6),
            Err(Error::Invalid)
        )
    });
    let job = p.start_conversion(v, &down, OP, true, 7).unwrap();
    assert_eq!((job.copies, job.generation), (1, down.policy.generation));
    assert_eq!(p.preview_conversion(v).unwrap().remaining_extents, 1);
}

#[test]
fn invalid_actions_and_stale_jobs_cannot_change_a_later_job() {
    let (mut p, v, _) = fresh();
    let job = start(&mut p, v);
    unchanged(&mut p, v, |p| {
        assert_eq!(p.control_conversion(v, job, Resume, 5), Err(Error::Invalid));
        let stale = Conversion {
            generation: job.generation + 1,
            ..job
        };
        assert_eq!(p.control_conversion(v, stale, Pause, 5), Err(Error::Busy));
    });
    let paused = p.control_conversion(v, job, Pause, 6).unwrap().unwrap();
    unchanged(&mut p, v, |p| {
        assert_eq!(
            p.control_conversion(v, paused, Pause, 7),
            Err(Error::Invalid)
        );
        assert_eq!(p.control_conversion(v, job, Cancel, 7), Err(Error::Busy));
    });
    assert_eq!(p.control_conversion(v, paused, Cancel, 8), Ok(None));
    let view = p.preview_conversion(v).unwrap();
    p.start_conversion(v, &view, [8; 16], false, 9).unwrap();
    unchanged(&mut p, v, |p| {
        assert_eq!(p.control_conversion(v, job, Cancel, 10), Err(Error::Busy))
    });
}

#[derive(Debug, PartialEq, Eq)]
struct State {
    commit: u64,
    job: Option<Conversion>,
    policy: crate::protection::CopyPolicy,
    mapping: (crate::format::BlockPtr, u32),
}

fn state(p: &mut Pool<impl Disk>, v: VolId, f: ObjId) -> State {
    State {
        commit: p.last_commit(),
        job: p.conversion(v).unwrap(),
        policy: p.copy_policy(v).unwrap(),
        mapping: p.file_reference(v, f, 0).unwrap().unwrap(),
    }
}

// Every transition must have exactly two possible recovered states, including
// the associated policy. Use the same image to lose a metadata write and to
// replay the successful transaction up to a partially persisted ring slot.
fn exercise_publication(
    mut p: P,
    v: VolId,
    f: ObjId,
    change: impl Fn(&mut P) -> Result<(), Error>,
) -> P {
    let before = state(&mut p, v, f);
    let mut replay = SimDisk::from_image(p.disk_mut().image().to_vec());
    p.disk_mut().start_trace();
    change(&mut p).unwrap();
    let trace = p.disk_mut().take_trace();
    let after = state(&mut p, v, f);
    assert_eq!(after.commit, before.commit + 1);
    assert_eq!(before.mapping, after.mapping);
    let check = |disk, expected: &State| {
        let mut view = Pool::open(disk, Mode::ReadOnly).unwrap();
        assert_eq!(&state(&mut view, v, f), expected);
    };

    let slot = slot_block(MIN_POOL_BYTES / PAGE, 0, recent_pos(after.commit)) * PAGE;
    let publish = trace
        .iter()
        .position(|op| matches!(op, Step::Write { off, .. } if *off == slot))
        .unwrap();
    let Step::Write { off, .. } = &trace[0] else {
        panic!("expected metadata before slot")
    };
    let mut bad = Pool::open(
        SimDisk::from_image(replay.image().to_vec()),
        Mode::ReadWrite,
    )
    .unwrap();
    bad.disk_mut().lose_next_write_at = Some(*off);
    bad.disk_mut().start_attempts();
    assert!(change(&mut bad).is_err());
    assert!(bad.is_failed());
    assert!(
        !bad.disk_mut()
            .take_attempts()
            .iter()
            .any(|op| matches!(op, Attempt::Write(at, _) if *at == slot))
    );
    check(bad.into_disk().power_cut(&mut Rng::new(1)), &before);

    for step in &trace[..publish] {
        replay.replay(step);
    }
    check(replay.power_cut(&mut Rng::new(2)), &before);
    replay.replay(&trace[publish]);
    check(replay.cut_single_write(0x55), &before);
    check(replay.cut_single_write(0xff), &after);
    let mut disk = p.into_disk();
    let mut older = Pool::open_at(&mut disk, before.commit, Mode::ReadOnly).unwrap();
    assert_eq!(state(&mut older, v, f), before);
    drop(older);
    let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
    assert_eq!(state(&mut p, v, f), after);
    p
}

#[test]
fn each_control_and_policy_reversal_survives_cuts_as_one_change() {
    let (mut p, v, f) = fresh();
    let preview = p.preview_conversion(v).unwrap();
    p = exercise_publication(p, v, f, |p| {
        p.start_conversion(v, &preview, OP, false, 4).map(drop)
    });
    let job = p.conversion(v).unwrap().unwrap();
    let paused = Conversion {
        paused: true,
        ..job
    };
    for (from, action, to) in [
        (job, Pause, Some(paused)),
        (paused, Resume, Some(job)),
        (job, Cancel, None),
    ] {
        p = exercise_publication(p, v, f, |p| {
            p.control_conversion(v, from, action, 5).map(drop)
        });
        assert_eq!(p.conversion(v), Ok(to));
    }
    let preview = p.preview_conversion(v).unwrap();
    let job = p.start_conversion(v, &preview, [8; 16], false, 6).unwrap();
    let current = p.copy_policy(v).unwrap();
    unchanged(&mut p, v, |p| {
        assert_eq!(p.set_copy_policy(v, current, 2, false, 6), Ok(current));
        assert_eq!(
            p.set_copy_policy(v, current, 1, false, 6),
            Err(Error::Invalid)
        );
    });
    p = exercise_publication(p, v, f, |p| {
        p.set_copy_policy(v, current, 1, true, 7).map(drop)
    });
    assert_eq!(p.conversion(v), Ok(None));
    let one = p.copy_policy(v).unwrap();
    assert_eq!((one.generation, one.copies), (current.generation + 1, 1));
    p.set_copy_policy(v, one, 2, false, 8).unwrap();
    unchanged(&mut p, v, |p| {
        assert_eq!(p.control_conversion(v, job, Pause, 9), Err(Error::Busy))
    });
    assert!(p.check().unwrap().is_clean());
}

#[test]
fn scheduler_cursor_wraps_after_a_paused_job_without_disk_access() {
    let (mut p, v, _) = fresh();
    assert_eq!(p.next_conversion(None), None);
    let (other, _) = add_volume(&mut p, "b", [4; 16]);
    let first = start(&mut p, v);
    let view = p.preview_conversion(other).unwrap();
    let next = p.start_conversion(other, &view, [6; 16], false, 7).unwrap();
    let paused = p.control_conversion(v, first, Pause, 8).unwrap().unwrap();
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    p.disk_mut().start_attempts();
    assert_eq!(p.next_conversion(None), Some((v, paused)));
    assert_eq!(p.next_conversion(Some(v)), Some((other, next)));
    assert_eq!(p.next_conversion(Some(other)), Some((v, paused)));
    assert!(p.disk_mut().take_attempts().is_empty());
}
