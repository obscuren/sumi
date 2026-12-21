//! The operator's trial choices on disposable pools: discard in each state,
//! keep, try, every refusal previewed exactly as the choice refuses it and
//! writing nothing, a stale confirmation, the stuck operator of 6L-2 freed,
//! the record's write order and every cut through it, a rewind meeting each
//! new state, and the system list.
use super::*;
use crate::format::install::Place;
use crate::pool::compat::{put_manifest, this_manifest};
use crate::sim::{Attempt, Rng, SimDisk};
use crate::{
    BLOCK, FormatOptions, MIN_POOL_BYTES, Mode, NAMED_SYSTEM, OpenError, Owner, SystemError,
    SystemRole, staged_system_name,
};
use alloc::vec;

const PAGE: u64 = BLOCK as u64;
const N: u64 = MIN_POOL_BYTES / PAGE;
const POOL: Guid = [0x11; 16];
const INSTALL: Guid = [0x49; 16];
const SYS: Guid = [0xA1; 16];
const TRY: Guid = [0xB2; 16];
const NEXT: Guid = [0xC3; 16];
const HOME: Guid = [0xD4; 16];
const GONE: Guid = [0xE5; 16];
const PLACE: Place = Place {
    pool: POOL,
    blocks: N,
};
const ROOT: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o755,
};
const S: u64 = 1_000_000_000;
type P = Pool<SimDisk>;

fn fresh() -> P {
    let opts = FormatOptions {
        pool_uuid: POOL,
        device_uuid: [0x22; 16],
        install_uuid: INSTALL,
        now_ns: 1,
    };
    Pool::format(SimDisk::new(MIN_POOL_BYTES), &opts).unwrap()
}

/// A sealed system volume holding a manifest this system can try (6L-3b).
fn sealed(p: &mut P, name: &str, uuid: Guid) -> VolId {
    let vol = p
        .create_volume(name, uuid, VolumeKind::Sealed, ROOT, 1)
        .unwrap();
    put_manifest(p, vol, this_manifest().encode().as_bytes());
    vol
}

/// `sys` (SYS, the default) and two staged systems (TRY, NEXT), committed at 1.
fn systems() -> P {
    let mut p = fresh();
    sealed(&mut p, NAMED_SYSTEM, SYS);
    sealed(&mut p, &staged_system_name(&TRY), TRY);
    sealed(&mut p, &staged_system_name(&NEXT), NEXT);
    assert_eq!(p.commit(S), Ok(1));
    p.set_default_system(SYS).unwrap();
    p
}

fn record(p: &P) -> InstallRecord {
    p.install_record().unwrap()
}

fn choose(p: &mut P, choice: TrialChoice) -> Result<Guid, TrialError> {
    let seen = record(p);
    p.choose_trial(choice, &seen)
}

fn armed() -> P {
    let mut p = systems();
    assert_eq!(choose(&mut p, TrialChoice::Try(TRY)), Ok(TRY));
    p
}

fn consumed() -> P {
    let mut p = armed();
    let started = p.consume_trial().unwrap().unwrap();
    assert_eq!(started.uuid(), TRY);
    p
}

fn copies() -> [u64; 2] {
    PLACE.copies().unwrap()
}

fn on_disk(d: &mut SimDisk) -> [InstallRecord; 2] {
    copies().map(|at| {
        let mut b = [0; BLOCK];
        d.read(at * PAGE, &mut b).unwrap();
        InstallRecord::decode(PLACE, at, &b).unwrap()
    })
}

fn writes(d: &mut SimDisk) -> usize {
    d.take_attempts()
        .iter()
        .filter(|a| !matches!(a, Attempt::Read(..)))
        .count()
}

fn refused(r: TrialRefusal) -> Result<Guid, TrialError> {
    Err(TrialError::Refused(r))
}

/// `pool` after `choice` is refused with `why`: previewed so, and nothing written.
fn refuses(p: &mut P, choice: TrialChoice, why: TrialRefusal) {
    let before = record(p);
    assert_eq!(p.trial_refusal(choice), Some(why), "{choice:?}");
    p.disk_mut().start_attempts();
    assert_eq!(choose(p, choice), refused(why), "{choice:?}");
    assert_eq!(writes(p.disk_mut()), 0, "{choice:?}");
    assert_eq!(record(p), before);
    assert!(!p.is_failed());
}

#[test]
fn discard_clears_an_armed_or_consumed_trial_and_keeps_the_default() {
    // Nothing to discard: refused, nothing written.
    let mut p = systems();
    refuses(&mut p, TrialChoice::Discard, TrialRefusal::NoTrial);
    p.disk_mut().start_attempts();
    assert_eq!(p.discard_trial(), Err(Error::NotFound));
    assert_eq!(writes(p.disk_mut()), 0);
    for mut p in [armed(), consumed()] {
        let before = record(&p);
        assert_ne!(before.trial, TrialState::None);
        assert_eq!(p.trial_refusal(TrialChoice::Discard), None);
        assert_eq!(choose(&mut p, TrialChoice::Discard), Ok(TRY));
        let after = record(&p);
        assert_eq!(
            after,
            InstallRecord {
                generation: before.generation + 1,
                trial: TrialState::None,
                ..before
            }
        );
        assert_eq!(on_disk(p.disk_mut()), [after, after]);
        // The default serves; an armed trial no longer starts.
        assert_eq!(p.system_to_serve(None).map(|s| s.uuid), Ok(SYS));
        assert!(p.consume_trial().unwrap().is_none());
        // The discarded system is no longer kept from removal; the default is.
        let sys = p.volume(NAMED_SYSTEM).unwrap().unwrap();
        assert_eq!(p.remove_volume(sys), Err(Error::Busy));
        let tried = p.volume(&staged_system_name(&TRY)).unwrap().unwrap();
        assert_eq!(p.remove_volume(tried), Ok(()));
        // A second discard finds nothing.
        refuses(&mut p, TrialChoice::Discard, TrialRefusal::NoTrial);
        // The whole change survives a reopen.
        let q = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
        assert_eq!(q.install_record(), Some(after));
    }
}

#[test]
fn a_broken_trial_can_be_discarded_but_not_kept() {
    let mut p = consumed();
    let tried = p.volume(&staged_system_name(&TRY)).unwrap().unwrap();
    // A second live volume with the trial's uuid makes it ambiguous.
    let mut twin = p.vols.live[&tried.0].clone();
    twin.name = String::from("try-twin");
    p.vols.live.insert(900, twin);
    refuses(&mut p, TrialChoice::Keep, TrialRefusal::Unusable(TRY));
    assert_eq!(choose(&mut p, TrialChoice::Discard), Ok(TRY));
    assert_eq!(record(&p).trial, TrialState::None);
    assert_eq!(record(&p).default_system, Some(SYS));
}

#[test]
fn keep_promotes_only_a_consumed_trial() {
    let mut p = systems();
    refuses(&mut p, TrialChoice::Keep, TrialRefusal::NoTrial);
    let mut p = armed();
    refuses(&mut p, TrialChoice::Keep, TrialRefusal::NotStarted(TRY));
    let mut p = consumed();
    let before = record(&p);
    assert_eq!(p.trial_refusal(TrialChoice::Keep), None);
    assert_eq!(choose(&mut p, TrialChoice::Keep), Ok(TRY));
    let after = record(&p);
    assert_eq!(
        after,
        InstallRecord {
            generation: before.generation + 1,
            default_system: Some(TRY),
            trial: TrialState::None,
            ..before
        }
    );
    assert_eq!(on_disk(p.disk_mut()), [after, after]);
    assert_eq!(p.system_to_serve(None).map(|s| s.uuid), Ok(TRY));
    // Keeping again finds nothing; the old default is retained, no longer kept.
    refuses(&mut p, TrialChoice::Keep, TrialRefusal::NoTrial);
    let sys = p.volume(NAMED_SYSTEM).unwrap().unwrap();
    assert_eq!(p.remove_volume(sys), Ok(()));
}

#[test]
fn try_arms_once_and_every_refusal_is_previewed_and_writes_nothing() {
    let mut p = systems();
    let before = record(&p);
    assert_eq!(p.trial_refusal(TrialChoice::Try(TRY)), None);
    assert_eq!(choose(&mut p, TrialChoice::Try(TRY)), Ok(TRY));
    assert_eq!(
        record(&p),
        InstallRecord {
            generation: before.generation + 1,
            trial: TrialState::Armed(TRY),
            ..before
        }
    );
    // Armed: neither the same nor another system again until discarded.
    refuses(
        &mut p,
        TrialChoice::Try(TRY),
        TrialRefusal::AlreadyArmed(TRY),
    );
    refuses(
        &mut p,
        TrialChoice::Try(NEXT),
        TrialRefusal::AlreadyArmed(TRY),
    );
    // Consumed: a new try replaces it.
    p.consume_trial().unwrap().unwrap();
    assert_eq!(choose(&mut p, TrialChoice::Try(NEXT)), Ok(NEXT));
    assert_eq!(record(&p).trial, TrialState::Armed(NEXT));
    assert_eq!(choose(&mut p, TrialChoice::Discard), Ok(NEXT));

    refuses(&mut p, TrialChoice::Try(SYS), TrialRefusal::IsDefault(SYS));
    refuses(
        &mut p,
        TrialChoice::Try(GONE),
        TrialRefusal::NoSuchSystem(GONE),
    );
    // Not sealed, and sealed but not committed (behind the unsaved change).
    p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    refuses(&mut p, TrialChoice::Try(HOME), TrialRefusal::Uncommitted);
    assert_eq!(p.commit(2 * S), Ok(2));
    refuses(&mut p, TrialChoice::Try(HOME), TrialRefusal::Unusable(HOME));
    sealed(&mut p, "system-late", GONE);
    refuses(&mut p, TrialChoice::Try(GONE), TrialRefusal::Uncommitted);
    // A twin of a committed system is ambiguous.
    let mut p = systems();
    let next = p.volume(&staged_system_name(&NEXT)).unwrap().unwrap();
    let mut twin = p.vols.live[&next.0].clone();
    twin.name = String::from("next-twin");
    p.vols.live.insert(900, twin);
    refuses(&mut p, TrialChoice::Try(NEXT), TrialRefusal::Unusable(NEXT));
    // No default: refused for every system (the disk must be recreated).
    let mut p = fresh();
    sealed(&mut p, NAMED_SYSTEM, SYS);
    sealed(&mut p, &staged_system_name(&TRY), TRY);
    assert_eq!(p.commit(S), Ok(1));
    refuses(&mut p, TrialChoice::Try(TRY), TrialRefusal::NoDefault);
    refuses(&mut p, TrialChoice::Keep, TrialRefusal::NoTrial);
}

#[test]
fn a_stale_or_read_only_choice_changes_nothing() {
    let mut p = systems();
    let seen = record(&p);
    // Another choice lands between the preview and the confirmation.
    assert_eq!(choose(&mut p, TrialChoice::Try(TRY)), Ok(TRY));
    let now = record(&p);
    p.disk_mut().start_attempts();
    for choice in [
        TrialChoice::Discard,
        TrialChoice::Keep,
        TrialChoice::Try(NEXT),
    ] {
        assert_eq!(
            p.choose_trial(choice, &seen),
            refused(TrialRefusal::Stale),
            "{choice:?}"
        );
    }
    assert_eq!(writes(p.disk_mut()), 0);
    assert_eq!(record(&p), now);
    // Read-only: previewed as a writable pool would be, refused by the mode.
    let mut ro = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    assert_eq!(ro.trial_refusal(TrialChoice::Discard), None);
    assert_eq!(
        ro.trial_refusal(TrialChoice::Keep),
        Some(TrialRefusal::NotStarted(TRY))
    );
    ro.disk_mut().start_attempts();
    assert_eq!(
        ro.choose_trial(TrialChoice::Discard, &now),
        Err(TrialError::Pool(Error::ReadOnly))
    );
    assert_eq!(ro.discard_trial(), Err(Error::ReadOnly));
    assert_eq!(writes(ro.disk_mut()), 0);
}

/// The rescue menu (6J-7) calls `choose_trial` itself, with the record it
/// showed. A record that came back to the same pointers through other
/// choices (try, then discard) differs from it only in its generation: that
/// is still another record, and the confirmation is stale.
#[test]
fn a_record_that_moved_only_in_generation_is_stale() {
    let mut p = systems();
    let seen = record(&p);
    assert_eq!(choose(&mut p, TrialChoice::Try(TRY)), Ok(TRY));
    assert_eq!(choose(&mut p, TrialChoice::Discard), Ok(TRY));
    let now = record(&p);
    assert_eq!(
        now,
        InstallRecord {
            generation: seen.generation + 2,
            ..seen
        }
    );
    p.disk_mut().start_attempts();
    for choice in [
        TrialChoice::Try(TRY),
        TrialChoice::Try(NEXT),
        TrialChoice::Discard,
        TrialChoice::Keep,
    ] {
        assert_eq!(
            p.choose_trial(choice, &seen),
            refused(TrialRefusal::Stale),
            "{choice:?}"
        );
    }
    assert_eq!(writes(p.disk_mut()), 0);
    assert_eq!(record(&p), now);
    // The record it moved to is the one a fresh confirmation binds.
    assert_eq!(p.choose_trial(TrialChoice::Try(NEXT), &now), Ok(NEXT));
}

#[test]
fn the_stuck_operator_of_6l2_now_has_a_way_out() {
    // Root 1 holds only SYS. TRY is staged at 2, tried and kept (the default).
    let mut p = fresh();
    sealed(&mut p, NAMED_SYSTEM, SYS);
    assert_eq!(p.commit(S), Ok(1));
    p.set_default_system(SYS).unwrap();
    sealed(&mut p, &staged_system_name(&TRY), TRY);
    sealed(&mut p, &staged_system_name(&NEXT), NEXT);
    assert_eq!(p.commit(2 * S), Ok(2));
    assert_eq!(choose(&mut p, TrialChoice::Try(TRY)), Ok(TRY));
    p.consume_trial().unwrap().unwrap();
    assert_eq!(choose(&mut p, TrialChoice::Keep), Ok(TRY));
    // NEXT is armed; root 1 lacks the default TRY.
    assert_eq!(choose(&mut p, TrialChoice::Try(NEXT)), Ok(NEXT));
    p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(3 * S), Ok(3));
    let mut d = p.into_disk();
    // Stuck, as 6L-2 left it: the rewind is refused and so is a new default.
    assert_eq!(
        Pool::open_at(&mut d, 1, Mode::ReadWrite).err(),
        Some(OpenError::Ineligible)
    );
    let mut q = Pool::open(&mut d, Mode::ReadWrite).unwrap();
    assert_eq!(q.set_default_system(SYS), Err(Error::Busy));
    // The way out: discard the trial, then name a default root 1 holds.
    let seen = q.install_record().unwrap();
    assert_eq!(q.choose_trial(TrialChoice::Discard, &seen), Ok(NEXT));
    q.set_default_system(SYS).unwrap();
    drop(q);
    let mut q = Pool::open_at(&mut d, 1, Mode::ReadWrite).unwrap();
    assert_eq!(q.last_commit(), 1);
    assert_eq!(q.system_to_serve(None).map(|s| s.uuid), Ok(SYS));
    assert_eq!(q.install_record().unwrap().trial, TrialState::None);
    // The record survived the rewind as written.
    drop(q);
    let q = Pool::open(&mut d, Mode::ReadOnly).unwrap();
    assert_eq!(q.last_commit(), 1);
    assert_eq!(q.install_record().unwrap().default_system, Some(SYS));
}

/// The pool image before each choice, the choice, and the record it writes.
fn changes() -> Vec<(Vec<u8>, TrialChoice, InstallRecord)> {
    [
        (systems(), TrialChoice::Try(TRY)),
        (consumed(), TrialChoice::Keep),
        (armed(), TrialChoice::Discard),
        (consumed(), TrialChoice::Discard),
    ]
    .into_iter()
    .map(|(p, choice)| {
        let image = p.into_disk().image().to_vec();
        let mut q = Pool::open(SimDisk::from_image(image.clone()), Mode::ReadWrite).unwrap();
        let seen = record(&q);
        q.choose_trial(choice, &seen).unwrap();
        (image, choice, record(&q))
    })
    .collect()
}

#[test]
fn each_choice_writes_77_flushes_verifies_then_n_minus_78() {
    let [a, b] = copies().map(|at| at * PAGE);
    for (image, choice, after) in changes() {
        let mut q = Pool::open(SimDisk::from_image(image), Mode::ReadWrite).unwrap();
        let seen = record(&q);
        q.disk_mut().start_attempts();
        assert!(q.choose_trial(choice, &seen).is_ok(), "{choice:?}");
        let attempts = q.disk_mut().take_attempts();
        let first = attempts
            .iter()
            .position(|op| *op == Attempt::Read(a, BLOCK))
            .unwrap();
        assert!(
            attempts[..first]
                .iter()
                .all(|op| matches!(op, Attempt::Read(..))),
            "{choice:?}"
        );
        assert_eq!(
            attempts[first..],
            [
                Attempt::Read(a, BLOCK),
                Attempt::Read(b, BLOCK),
                Attempt::Write(a, BLOCK),
                Attempt::Flush,
                Attempt::Read(a, BLOCK),
                Attempt::Write(b, BLOCK),
                Attempt::Flush,
                Attempt::Read(b, BLOCK),
                Attempt::Read(a, BLOCK),
            ],
            "{choice:?}"
        );
        assert_eq!(on_disk(q.disk_mut()), [after, after], "{choice:?}");
    }
}

#[test]
fn a_cut_during_each_choice_leaves_the_old_or_the_new_record() {
    for (image, choice, after) in changes() {
        let before = Pool::open(SimDisk::from_image(image.clone()), Mode::ReadOnly)
            .unwrap()
            .install_record()
            .unwrap();
        // 0..=2: the disk goes at each write (77, N−78, never); 3: the
        // first flush fails and the cut keeps the cached copy or not.
        for case in 0..=3u64 {
            for seed in 0..8 {
                let mut q =
                    Pool::open(SimDisk::from_image(image.clone()), Mode::ReadWrite).unwrap();
                if case == 3 {
                    q.disk_mut().fail_flush_after(0);
                } else {
                    q.disk_mut().arm_cut_after(case);
                }
                let result = q.choose_trial(choice, &before);
                assert_eq!(result.is_ok(), case == 2, "{choice:?} case {case}");
                assert_eq!(q.is_failed(), result.is_err());
                if let Err(e) = result {
                    assert!(matches!(e, TrialError::Pool(_)), "{e:?}");
                    assert_eq!(q.install_record(), Some(before));
                }
                let cut = q.into_disk().power_cut(&mut Rng::new(seed));
                let mut r = Pool::open(cut, Mode::ReadWrite).unwrap();
                let got = r.install_record().unwrap();
                match case {
                    0 => assert_eq!(got, before, "{choice:?}"),
                    1 | 2 => assert_eq!(got, after, "{choice:?} case {case}"),
                    _ => assert!(got == before || got == after, "{choice:?}"),
                }
                assert_eq!(on_disk(r.disk_mut()), [got, got]);
                // After the cut the choice is made at most once: the old
                // record allows it again, the new one previews a refusal
                // (or, for a try, a different one).
                if got == after {
                    assert_ne!(r.trial_refusal(choice), None, "{choice:?}");
                }
            }
        }
    }
}

#[test]
fn a_rewind_meets_each_new_state() {
    // Root 1: SYS (default) and TRY. Root 2 adds NEXT and a home.
    let base = || {
        let mut p = fresh();
        sealed(&mut p, NAMED_SYSTEM, SYS);
        sealed(&mut p, &staged_system_name(&TRY), TRY);
        assert_eq!(p.commit(S), Ok(1));
        p.set_default_system(SYS).unwrap();
        sealed(&mut p, &staged_system_name(&NEXT), NEXT);
        p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
            .unwrap();
        assert_eq!(p.commit(2 * S), Ok(2));
        p
    };
    // Discarded: nothing left to reconcile, so the rewind writes no record.
    let mut p = base();
    assert_eq!(choose(&mut p, TrialChoice::Try(NEXT)), Ok(NEXT));
    assert_eq!(choose(&mut p, TrialChoice::Discard), Ok(NEXT));
    let discarded = record(&p);
    let q = Pool::open_at(p.into_disk(), 1, Mode::ReadWrite).unwrap();
    assert_eq!(q.install_record(), Some(discarded));
    // Armed by a try: the rewind disarms it, and a confirmation shown
    // before the rewind is stale after it.
    let mut p = base();
    assert_eq!(choose(&mut p, TrialChoice::Try(TRY)), Ok(TRY));
    let seen = record(&p);
    let mut q = Pool::open_at(p.into_disk(), 1, Mode::ReadWrite).unwrap();
    assert_eq!(q.install_record().unwrap().trial, TrialState::None);
    assert_eq!(
        q.choose_trial(TrialChoice::Discard, &seen),
        refused(TrialRefusal::Stale)
    );
    refuses(&mut q, TrialChoice::Discard, TrialRefusal::NoTrial);
    // Consumed, and the root holds it: kept, so it can still be kept.
    let mut p = base();
    assert_eq!(choose(&mut p, TrialChoice::Try(TRY)), Ok(TRY));
    p.consume_trial().unwrap().unwrap();
    let mut q = Pool::open_at(p.into_disk(), 1, Mode::ReadWrite).unwrap();
    assert_eq!(q.install_record().unwrap().trial, TrialState::Consumed(TRY));
    assert_eq!(choose(&mut q, TrialChoice::Keep), Ok(TRY));
    // Consumed, and the root lacks it: cleared, nothing to keep or discard.
    let mut p = base();
    assert_eq!(choose(&mut p, TrialChoice::Try(NEXT)), Ok(NEXT));
    p.consume_trial().unwrap().unwrap();
    let mut q = Pool::open_at(p.into_disk(), 1, Mode::ReadWrite).unwrap();
    assert_eq!(q.install_record().unwrap().trial, TrialState::None);
    refuses(&mut q, TrialChoice::Keep, TrialRefusal::NoTrial);
    refuses(&mut q, TrialChoice::Discard, TrialRefusal::NoTrial);
    // Kept: the new default decides which roots a rewind may select.
    let mut p = base();
    assert_eq!(choose(&mut p, TrialChoice::Try(NEXT)), Ok(NEXT));
    p.consume_trial().unwrap().unwrap();
    assert_eq!(choose(&mut p, TrialChoice::Keep), Ok(NEXT));
    let kept = record(&p);
    let mut d = p.into_disk();
    let before = d.image().to_vec();
    d.start_attempts();
    assert_eq!(
        Pool::open_at(&mut d, 1, Mode::ReadWrite).err(),
        Some(OpenError::Ineligible)
    );
    assert_eq!(writes(&mut d), 0);
    assert_eq!(d.image(), &before[..]);
    let mut ro = Pool::open_at(&mut d, 1, Mode::ReadOnly).unwrap();
    assert_eq!(
        ro.system_to_serve(None),
        Err(SystemError::Missing {
            role: SystemRole::Default,
            uuid: NEXT
        })
    );
    drop(ro);
    let q = Pool::open(&mut d, Mode::ReadWrite).unwrap();
    assert_eq!(q.install_record(), Some(kept));
}

#[test]
fn systems_lists_each_once_the_default_then_the_trial_then_by_name() {
    let mut p = armed();
    let sys = p.volume(NAMED_SYSTEM).unwrap().unwrap();
    let tried = p.volume(&staged_system_name(&TRY)).unwrap().unwrap();
    let next = p.volume(&staged_system_name(&NEXT)).unwrap().unwrap();
    p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    // The default is not checked; every other usable system is (6L-3b).
    let entry = |uuid, vol: VolId, name: String, default, trial| SystemEntry {
        uuid,
        volume: Some((vol, name)),
        default,
        trial,
        usable: true,
        compatibility: if default {
            Compatibility::NotChecked
        } else {
            Compatibility::Compatible
        },
    };
    let listed = vec![
        entry(SYS, sys, NAMED_SYSTEM.into(), true, None),
        entry(
            TRY,
            tried,
            staged_system_name(&TRY),
            false,
            Some(TrialMark::Armed),
        ),
        entry(NEXT, next, staged_system_name(&NEXT), false, None),
    ];
    assert_eq!(p.systems(), Ok(listed.clone()));
    // A list can show unsaved state, but D31 requires a durable root
    // for the account and service checks before selector publication.
    assert_eq!(p.consume_trial(), Err(Error::Busy));
    p.commit(2 * S).unwrap();
    p.consume_trial().unwrap().unwrap();
    let mut consumed = listed.clone();
    consumed[1].trial = Some(TrialMark::Consumed);
    assert_eq!(p.systems(), Ok(consumed));
    // A system staged later, not yet committed: listed, not usable.
    let late = sealed(&mut p, "zz-late", GONE);
    let mut with_late = p.systems().unwrap();
    assert_eq!(
        with_late.pop(),
        Some(SystemEntry {
            uuid: GONE,
            volume: Some((late, "zz-late".into())),
            default: false,
            trial: None,
            usable: false,
            compatibility: Compatibility::NotChecked,
        })
    );
    // A pointer naming no live volume, or a volume of another kind, is
    // listed once, unusable, in its place.
    let mut q = systems();
    let home = q
        .create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    q.install = Some(InstallRecord {
        default_system: Some(GONE),
        trial: TrialState::Consumed(HOME),
        ..record(&q)
    });
    let got = q.systems().unwrap();
    assert_eq!(got.len(), 5);
    assert_eq!(
        got[0],
        SystemEntry {
            uuid: GONE,
            volume: None,
            default: true,
            trial: None,
            usable: false,
            compatibility: Compatibility::NotChecked,
        }
    );
    assert_eq!(
        got[1],
        SystemEntry {
            uuid: HOME,
            volume: Some((home, "home".into())),
            default: false,
            trial: Some(TrialMark::Consumed),
            usable: false,
            compatibility: Compatibility::NotChecked,
        }
    );
    assert!(got[2..].iter().all(|e| !e.default && e.trial.is_none()));
    assert_eq!(
        got[2..].iter().map(|e| e.uuid).collect::<Vec<_>>(),
        [SYS, TRY, NEXT]
    );
    // A failed pool answers nothing.
    q.failed = true;
    assert_eq!(q.systems(), Err(Error::Failed));
}
