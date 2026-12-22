//! Retained system volumes on disposable pools: names, which system a start
//! serves and every way that fails closed, the selected systems kept from
//! `remove_volume`, and a writable rewind reconciled with the record
//! (disarmed trial, cleared consumed trial, refused target), through cuts.
use super::*;
use crate::format::install::Place;
use crate::pool::compat::{put_manifest, this_manifest};
use crate::sim::{Attempt, Rng, SimDisk};
use crate::{BLOCK, DiskError, FormatOptions, MIN_POOL_BYTES, Mode, OpenError, Owner};
use alloc::{format, vec::Vec};

const PAGE: u64 = BLOCK as u64;
const N: u64 = MIN_POOL_BYTES / PAGE;
const POOL: Guid = [0x11; 16];
const INSTALL: Guid = [0x49; 16];
const SYS: Guid = [0xA1; 16];
const TRY: Guid = [0xB2; 16];
const HOME: Guid = [0xC3; 16];
const LATE: Guid = [0xD4; 16];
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

fn copies() -> [u64; 2] {
    Place {
        pool: POOL,
        blocks: N,
    }
    .copies()
    .unwrap()
}

/// A sealed system volume holding a manifest this system can try (6L-3b).
fn sealed(p: &mut P, name: &str, uuid: Guid) -> VolId {
    let vol = p
        .create_volume(name, uuid, VolumeKind::Sealed, ROOT, 1)
        .unwrap();
    put_manifest(p, vol, this_manifest().encode().as_bytes());
    vol
}

/// `sys` (SYS) and the staged `system/b2…` (TRY), committed at 1; no default.
fn two_systems() -> P {
    let mut p = fresh();
    sealed(&mut p, NAMED_SYSTEM, SYS);
    sealed(&mut p, &staged_system_name(&TRY), TRY);
    assert_eq!(p.commit(S), Ok(1));
    p
}

fn served(role: SystemRole, uuid: Guid, vol: VolId) -> Result<ServedSystem, SystemError> {
    Ok(ServedSystem { role, uuid, vol })
}

fn vol_of<D: Disk>(p: &mut Pool<D>, name: &str) -> VolId {
    p.volume(name).unwrap().unwrap()
}

fn writes(d: &mut SimDisk) -> usize {
    d.take_attempts()
        .iter()
        .filter(|a| !matches!(a, Attempt::Read(..)))
        .count()
}

#[test]
fn staged_names_follow_the_uuid_and_nothing_else_parses() {
    let uuid: Guid = [
        0x00, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xf0, 0x0f, 0x10, 0x9a, 0xff, 0x7e,
        0x80,
    ];
    let name = staged_system_name(&uuid);
    assert_eq!(name, "system/000123456789abcdeff00f109aff7e80");
    assert_eq!(name.len(), 39);
    assert_eq!(staged_system_uuid(&name), Some(uuid));
    assert_eq!(staged_system_uuid(&staged_system_name(&TRY)), Some(TRY));
    let refused = [
        String::from(NAMED_SYSTEM),
        String::from("system/"),
        String::from("system"),
        String::from("system/000123456789ABCDEFF00F109AFF7E80"),
        String::from("system/000123456789abcdeff00f109aff7e8"),
        String::from("system/000123456789abcdeff00f109aff7e800"),
        String::from("system/000123456789abcdeff00f109aff7e8g"),
        String::from("sys/000123456789abcdeff00f109aff7e80"),
        format!("x{name}"),
        format!("{name}/"),
    ];
    for bad in refused {
        assert_eq!(staged_system_uuid(&bad), None, "{bad}");
    }
    // A valid volume name, and never the first system's.
    let mut p = fresh();
    assert!(
        p.create_volume(&name, uuid, VolumeKind::Sealed, ROOT, 1)
            .is_ok()
    );
    assert_ne!(name, NAMED_SYSTEM);
}

#[test]
fn a_start_serves_its_own_trial_then_the_default_and_never_sys_by_name() {
    let mut p = two_systems();
    let sys = vol_of(&mut p, NAMED_SYSTEM);
    let tried = vol_of(&mut p, &staged_system_name(&TRY));
    // No default yet (pools from before 6L-2): nothing, not the volume
    // named `sys` (owner ruling 2026-12-19), and no trial either.
    assert_eq!(p.system_to_serve(None), Err(SystemError::NoDefault));
    assert_eq!(
        p.system_to_serve(Some(&StartedTrial::new(TRY))),
        Err(SystemError::NoDefault)
    );
    p.set_default_system(SYS).unwrap();
    assert_eq!(
        p.system_to_serve(None),
        served(SystemRole::Default, SYS, sys)
    );
    // An armed trial is not served until a start consumes it.
    p.arm_trial(TRY).unwrap();
    assert_eq!(
        p.system_to_serve(None),
        served(SystemRole::Default, SYS, sys)
    );
    assert_eq!(
        p.system_to_serve(Some(&StartedTrial::new(TRY))),
        Err(SystemError::NotTheTrial(TRY))
    );
    let started = p.consume_trial().unwrap();
    assert_eq!(started.as_ref().map(StartedTrial::uuid), Some(TRY));
    assert_eq!(
        p.system_to_serve(started.as_ref()),
        served(SystemRole::Trial, TRY, tried)
    );
    assert_eq!(
        p.system_to_serve(Some(&StartedTrial::new(SYS))),
        Err(SystemError::NotTheTrial(SYS))
    );
    // The next start consumes nothing and boots the default: the trial ran once.
    let next = p.consume_trial().unwrap();
    assert_eq!(next, None);
    assert_eq!(
        p.system_to_serve(next.as_ref()),
        served(SystemRole::Default, SYS, sys)
    );
    // The same answers on a read-only open, which writes nothing.
    let mut d = p.into_disk();
    d.start_attempts();
    let mut ro = Pool::open(&mut d, Mode::ReadOnly).unwrap();
    assert_eq!(
        ro.system_to_serve(started.as_ref()),
        served(SystemRole::Trial, TRY, tried)
    );
    assert_eq!(
        ro.system_to_serve(None),
        served(SystemRole::Default, SYS, sys)
    );
    drop(ro);
    assert_eq!(writes(&mut d), 0);
    // Promoted, the trial is the default; `sys` is only a name now.
    let mut p = Pool::open(d, Mode::ReadWrite).unwrap();
    assert_eq!(p.promote_trial(), Ok(TRY));
    assert_eq!(
        p.system_to_serve(None),
        served(SystemRole::Default, TRY, tried)
    );
    // The start's token outlives its trial: refused once promoted.
    assert_eq!(
        p.system_to_serve(started.as_ref()),
        Err(SystemError::NotTheTrial(TRY))
    );
}

#[test]
fn every_unusable_pointer_fails_closed_without_falling_back() {
    let mut p = two_systems();
    let sys = vol_of(&mut p, NAMED_SYSTEM);
    p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    p.commit(2 * S).unwrap();
    p.set_default_system(SYS).unwrap();
    let good = p.install.unwrap();
    // A default naming no live volume: refused, `sys` is not tried.
    p.install = Some(InstallRecord {
        default_system: Some(LATE),
        ..good
    });
    assert_eq!(
        p.system_to_serve(None),
        Err(SystemError::Missing {
            role: SystemRole::Default,
            uuid: LATE,
        })
    );
    // A default naming a file volume.
    p.install = Some(InstallRecord {
        default_system: Some(HOME),
        ..good
    });
    assert_eq!(
        p.system_to_serve(None),
        Err(SystemError::Unusable {
            role: SystemRole::Default,
            uuid: HOME
        })
    );
    // A consumed trial whose system is gone, or not sealed: refused; the
    // supervisor asks again without it and gets the default.
    for (t, gone) in [(LATE, true), (HOME, false)] {
        p.install = Some(InstallRecord {
            trial: TrialState::Consumed(t),
            ..good
        });
        let role = SystemRole::Trial;
        let want = if gone {
            SystemError::Missing { role, uuid: t }
        } else {
            SystemError::Unusable { role, uuid: t }
        };
        assert_eq!(p.system_to_serve(Some(&StartedTrial::new(t))), Err(want));
        assert_eq!(
            p.system_to_serve(None),
            served(SystemRole::Default, SYS, sys)
        );
    }
    p.install = Some(good);
    // Two live volumes with the default's uuid are ambiguous; a detached one
    // is not served; an uncommitted one is not in the newest durable root.
    let original = p.vols.live[&sys.0].clone();
    let mut twin = original.clone();
    twin.name = String::from("sys-twin");
    p.vols.live.insert(900, twin);
    let unusable = Err(SystemError::Unusable {
        role: SystemRole::Default,
        uuid: SYS,
    });
    assert_eq!(p.system_to_serve(None), unusable);
    p.vols.live.remove(&900);
    p.vols.live.get_mut(&sys.0).unwrap().room.flags = 1;
    assert_eq!(p.system_to_serve(None), unusable);
    p.vols.live.get_mut(&sys.0).unwrap().room.flags = 0;
    p.vols.live.get_mut(&sys.0).unwrap().disk_root = None;
    assert_eq!(p.system_to_serve(None), unusable);
    p.vols.live.insert(sys.0, original);
    assert_eq!(
        p.system_to_serve(None),
        served(SystemRole::Default, SYS, sys)
    );
    // No record, and a failed pool.
    p.install = None;
    assert_eq!(p.system_to_serve(None), Err(SystemError::NoRecord));
    p.install = Some(good);
    p.failed = true;
    assert_eq!(
        p.system_to_serve(None),
        Err(SystemError::Pool(Error::Failed))
    );
    p.failed = false;
}

/// Owner ruling 2026-12-19 (K-L2 ruling 10): a pool whose record names no
/// default serves nothing, whatever `sys` is, and says the disk must be
/// recreated.
#[test]
fn without_a_default_nothing_is_served_not_even_sys() {
    let mut p = fresh();
    assert_eq!(p.system_to_serve(None), Err(SystemError::NoDefault));
    // A staged system alone.
    sealed(&mut p, &staged_system_name(&TRY), TRY);
    p.commit(S).unwrap();
    assert_eq!(p.system_to_serve(None), Err(SystemError::NoDefault));
    // `sys` uncommitted, then committed and sealed: still nothing.
    let sys = sealed(&mut p, NAMED_SYSTEM, SYS);
    assert_eq!(p.system_to_serve(None), Err(SystemError::NoDefault));
    p.commit(2 * S).unwrap();
    assert_eq!(p.system_to_serve(None), Err(SystemError::NoDefault));
    // A record naming a consumed trial but no default cannot be made
    // (`arm_trial` needs a default); read anyway, it is not served.
    let record = p.install.unwrap();
    p.install = Some(InstallRecord {
        trial: TrialState::Consumed(TRY),
        ..record
    });
    assert_eq!(
        p.system_to_serve(Some(&StartedTrial::new(TRY))),
        Err(SystemError::NoDefault)
    );
    p.install = Some(record);
    // The same on a read-only open, at the newest root and an older one.
    let mut d = p.into_disk();
    for commit in [2, 1] {
        let mut ro = Pool::open_at(&mut d, commit, Mode::ReadOnly).unwrap();
        assert_eq!(ro.system_to_serve(None), Err(SystemError::NoDefault));
    }
    // Naming the default is what makes it servable.
    let mut p = Pool::open(d, Mode::ReadWrite).unwrap();
    p.set_default_system(SYS).unwrap();
    assert_eq!(
        p.system_to_serve(None),
        served(SystemRole::Default, SYS, sys)
    );
    // A `sys` that is a file volume is no different.
    let mut q = fresh();
    q.create_volume(NAMED_SYSTEM, SYS, VolumeKind::File, ROOT, 1)
        .unwrap();
    q.commit(S).unwrap();
    assert_eq!(q.system_to_serve(None), Err(SystemError::NoDefault));
}

#[test]
fn the_no_default_refusal_says_to_recreate_the_disk() {
    let text = format!("{}", SystemError::NoDefault);
    assert!(text.contains("names no default system"), "{text}");
    assert!(text.contains("not even the volume named sys"), "{text}");
    assert!(text.contains("must be recreated"), "{text}");
    assert!(text.contains("before it writes anything"), "{text}");
    assert!(!text.contains("untouched"), "{text}");
    // The other refusals do not say so.
    let others = [
        SystemError::Pool(Error::Failed),
        SystemError::NoRecord,
        SystemError::NotTheTrial(TRY),
        SystemError::Missing {
            role: SystemRole::Default,
            uuid: SYS,
        },
        SystemError::Unusable {
            role: SystemRole::Trial,
            uuid: TRY,
        },
    ];
    for e in others {
        let text = format!("{e}");
        assert!(!text.contains("recreated"), "{e:?}: {text}");
    }
}

/// Rule 3's own uniqueness case (a `sys` sharing its uuid) went with rule 3
/// (owner ruling 2026-12-19); what stays is the default's: only damage
/// makes two live volumes with one uuid (`create_volume` refuses it), and
/// the default is unusable wherever the twin is listed.
#[test]
fn a_default_sharing_its_uuid_is_unusable_wherever_the_twin_is_listed() {
    let mut p = two_systems();
    p.set_default_system(SYS).unwrap();
    let sys = vol_of(&mut p, NAMED_SYSTEM);
    assert_eq!(
        p.system_to_serve(None),
        served(SystemRole::Default, SYS, sys)
    );
    let original = p.vols.live[&sys.0].clone();
    // The twin listed before `sys` and after it.
    for at in [0, 900] {
        let mut twin = original.clone();
        twin.name = String::from("sys-twin");
        assert!(p.vols.live.insert(at, twin).is_none());
        assert_eq!(
            p.system_to_serve(None),
            Err(SystemError::Unusable {
                role: SystemRole::Default,
                uuid: SYS
            }),
            "twin at {at}"
        );
        p.vols.live.remove(&at);
    }
    // A twin of another volume's uuid leaves the default alone.
    let tried = vol_of(&mut p, &staged_system_name(&TRY));
    let mut other = p.vols.live[&tried.0].clone();
    other.name = String::from("try-twin");
    p.vols.live.insert(900, other);
    assert_eq!(
        p.system_to_serve(None),
        served(SystemRole::Default, SYS, sys)
    );
}

#[test]
fn a_trial_is_served_only_for_this_starts_token() {
    let mut p = two_systems();
    p.set_default_system(SYS).unwrap();
    let sys = vol_of(&mut p, NAMED_SYSTEM);
    let tried = vol_of(&mut p, &staged_system_name(&TRY));
    p.arm_trial(TRY).unwrap();
    let started = p.consume_trial().unwrap().unwrap();
    assert_eq!(started.uuid(), TRY);
    // The record says `Consumed(TRY)`; only the token serves it.
    assert_eq!(p.install_record().unwrap().trial, TrialState::Consumed(TRY));
    assert_eq!(
        p.system_to_serve(Some(&started)),
        served(SystemRole::Trial, TRY, tried)
    );
    assert_eq!(
        p.system_to_serve(None),
        served(SystemRole::Default, SYS, sys)
    );
    // A trial armed and consumed again: the new token serves it, and a
    // token naming another system does not.
    p.arm_trial(TRY).unwrap();
    let again = p.consume_trial().unwrap().unwrap();
    assert_eq!(
        p.system_to_serve(Some(&again)),
        served(SystemRole::Trial, TRY, tried)
    );
    assert_eq!(
        p.system_to_serve(Some(&StartedTrial::new(SYS))),
        Err(SystemError::NotTheTrial(SYS))
    );
    // A trial replaced by another: the old token is refused.
    let third = sealed(&mut p, "system/third", LATE);
    p.commit(2 * S).unwrap();
    p.arm_trial(LATE).unwrap();
    let late = p.consume_trial().unwrap().unwrap();
    assert_eq!(
        p.system_to_serve(Some(&started)),
        Err(SystemError::NotTheTrial(TRY))
    );
    assert_eq!(
        p.system_to_serve(Some(&late)),
        served(SystemRole::Trial, LATE, third)
    );
}

/// The token lives in memory only (K-L2, gaps): within one process it keeps
/// serving its trial after the pool is reopened, for as long as the record
/// says `Consumed`, while a process without it consumes nothing and gets
/// the default.
#[test]
fn a_token_kept_in_one_process_serves_its_trial_across_a_reopen() {
    let mut p = two_systems();
    p.set_default_system(SYS).unwrap();
    let sys = vol_of(&mut p, NAMED_SYSTEM);
    let tried = vol_of(&mut p, &staged_system_name(&TRY));
    p.arm_trial(TRY).unwrap();
    let started = p.consume_trial().unwrap().unwrap();
    // Reopened read-only, then writable: the record still says `Consumed`,
    // and the kept token still serves the trial.
    let mut d = p.into_disk();
    let mut ro = Pool::open(&mut d, Mode::ReadOnly).unwrap();
    assert_eq!(
        ro.system_to_serve(Some(&started)),
        served(SystemRole::Trial, TRY, tried)
    );
    drop(ro);
    let mut p = Pool::open(d, Mode::ReadWrite).unwrap();
    assert_eq!(p.install_record().unwrap().trial, TrialState::Consumed(TRY));
    assert_eq!(
        p.system_to_serve(Some(&started)),
        served(SystemRole::Trial, TRY, tried)
    );
    // A process without the token (a restarted service) consumes nothing
    // and is served the default; the kept token is unaffected.
    assert_eq!(p.consume_trial(), Ok(None));
    assert_eq!(
        p.system_to_serve(None),
        served(SystemRole::Default, SYS, sys)
    );
    assert_eq!(
        p.system_to_serve(Some(&started)),
        served(SystemRole::Trial, TRY, tried)
    );
    // Once the record no longer says `Consumed`, the token is refused.
    assert_eq!(p.promote_trial(), Ok(TRY));
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert_eq!(
        p.system_to_serve(Some(&started)),
        Err(SystemError::NotTheTrial(TRY))
    );
}

/// 6L-2b: a restart within one boot serves again the system the boot's
/// first start latched, without a token and without consuming, whatever the
/// record selects now (its role says what), and fails closed when that
/// volume cannot stand for a system; a record with no default serves
/// nothing first.
#[test]
fn a_restart_serves_again_the_system_the_boot_started_with() {
    let mut p = two_systems();
    let sys = vol_of(&mut p, NAMED_SYSTEM);
    let tried = vol_of(&mut p, &staged_system_name(&TRY));
    for latched in [SYS, TRY, LATE] {
        assert_eq!(
            p.system_to_serve_again(latched),
            Err(SystemError::NoDefault)
        );
    }
    p.set_default_system(SYS).unwrap();
    assert_eq!(
        p.system_to_serve_again(SYS),
        served(SystemRole::Default, SYS, sys)
    );
    // A system the record does not select is only retained, never a trial.
    assert_eq!(
        p.system_to_serve_again(TRY),
        served(SystemRole::Retained, TRY, tried)
    );
    // An armed trial is not the boot's: arming changes nothing for a restart.
    p.arm_trial(TRY).unwrap();
    assert_eq!(
        p.system_to_serve_again(TRY),
        served(SystemRole::Retained, TRY, tried)
    );
    assert_eq!(
        p.system_to_serve_again(SYS),
        served(SystemRole::Default, SYS, sys)
    );
    assert_eq!(p.consume_trial().unwrap().map(|t| t.uuid()), Some(TRY));
    assert_eq!(
        p.system_to_serve_again(TRY),
        served(SystemRole::Trial, TRY, tried)
    );
    // A boot that started with the default keeps it while a consumed trial
    // (of an earlier boot) waits.
    assert_eq!(
        p.system_to_serve_again(SYS),
        served(SystemRole::Default, SYS, sys)
    );
    // The answers read and write nothing, on a read-only open too.
    let mut d = p.into_disk();
    d.start_attempts();
    let mut ro = Pool::open(&mut d, Mode::ReadOnly).unwrap();
    assert_eq!(
        ro.system_to_serve_again(TRY),
        served(SystemRole::Trial, TRY, tried)
    );
    drop(ro);
    assert_eq!(writes(&mut d), 0);
    let mut p = Pool::open(d, Mode::ReadWrite).unwrap();
    // Detached, ambiguous, uncommitted, not sealed or gone, the latched
    // system fails closed; no fallback.
    let unusable = |role| Err(SystemError::Unusable { role, uuid: TRY });
    let original = p.vols.live[&tried.0].clone();
    p.vols.live.get_mut(&tried.0).unwrap().room.flags = 1;
    assert_eq!(p.system_to_serve_again(TRY), unusable(SystemRole::Trial));
    p.vols.live.insert(tried.0, original.clone());
    let mut twin = original.clone();
    twin.name = String::from("twin");
    p.vols.live.insert(900, twin);
    assert_eq!(p.system_to_serve_again(TRY), unusable(SystemRole::Trial));
    p.vols.live.remove(&900);
    p.vols.live.get_mut(&tried.0).unwrap().disk_root = None;
    assert_eq!(p.system_to_serve_again(TRY), unusable(SystemRole::Trial));
    p.vols.live.insert(tried.0, original);
    assert_eq!(
        p.system_to_serve_again(TRY),
        served(SystemRole::Trial, TRY, tried)
    );
    p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(
        p.system_to_serve_again(HOME),
        Err(SystemError::Unusable {
            role: SystemRole::Retained,
            uuid: HOME
        })
    );
    assert_eq!(
        p.system_to_serve_again(LATE),
        Err(SystemError::Missing {
            role: SystemRole::Retained,
            uuid: LATE
        })
    );
    // Another trial armed during the boot replaces the consumed one: the
    // boot's trial is retained, not dropped for the default.
    let third = sealed(&mut p, "system/third", LATE);
    p.commit(3 * S).unwrap();
    p.arm_trial(LATE).unwrap();
    assert_eq!(p.install_record().unwrap().trial, TrialState::Armed(LATE));
    assert_eq!(
        p.system_to_serve_again(TRY),
        served(SystemRole::Retained, TRY, tried)
    );
    assert_eq!(
        p.system_to_serve_again(LATE),
        served(SystemRole::Retained, LATE, third)
    );
    // No record, and a failed pool.
    let good = p.install.unwrap();
    p.install = None;
    assert_eq!(p.system_to_serve_again(TRY), Err(SystemError::NoRecord));
    p.install = Some(good);
    p.failed = true;
    assert_eq!(
        p.system_to_serve_again(TRY),
        Err(SystemError::Pool(Error::Failed))
    );
    // Promoted mid-boot, the boot's trial is served again as the default,
    // and the old default is only retained.
    let mut p = two_systems();
    p.set_default_system(SYS).unwrap();
    p.arm_trial(TRY).unwrap();
    let started = p.consume_trial().unwrap().unwrap();
    assert_eq!(p.promote_trial(), Ok(TRY));
    assert_eq!(
        p.system_to_serve_again(TRY),
        served(SystemRole::Default, TRY, tried)
    );
    assert_eq!(
        p.system_to_serve_again(SYS),
        served(SystemRole::Retained, SYS, sys)
    );
    assert_eq!(
        p.system_to_serve(Some(&started)),
        Err(SystemError::NotTheTrial(TRY))
    );
}

#[test]
fn remove_volume_keeps_every_selected_system() {
    let mut p = two_systems();
    let sys = vol_of(&mut p, NAMED_SYSTEM);
    let tried = vol_of(&mut p, &staged_system_name(&TRY));
    let spare = sealed(&mut p, "system/spare", [0xE5; 16]);
    let plain = p
        .create_volume("plain", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    p.commit(2 * S).unwrap();
    let refused = |p: &mut P, v: VolId| {
        p.disk_mut().start_attempts();
        assert_eq!(p.remove_volume(v), Err(Error::Busy));
        assert!(!p.is_failed());
        assert!(!p.dirty());
        assert_eq!(writes(p.disk_mut()), 0);
    };
    // No default: nothing is served (the disk is to be recreated), and the
    // sealed `sys` is kept as it is until then.
    assert_eq!(p.system_to_serve(None), Err(SystemError::NoDefault));
    refused(&mut p, sys);
    p.set_default_system(SYS).unwrap();
    refused(&mut p, sys);
    p.arm_trial(TRY).unwrap();
    refused(&mut p, tried);
    assert_eq!(
        p.consume_trial().map(|t| t.map(|t| t.uuid())),
        Ok(Some(TRY))
    );
    refused(&mut p, tried);
    refused(&mut p, sys);
    assert_eq!(p.promote_trial(), Ok(TRY));
    refused(&mut p, tried);
    // What nothing selects goes: the old default, a spare system, a file volume.
    p.remove_volume(sys).unwrap();
    p.remove_volume(spare).unwrap();
    p.remove_volume(plain).unwrap();
    p.commit(3 * S).unwrap();
    assert_eq!(p.volume(NAMED_SYSTEM), Ok(None));
    // A `sys` that is not sealed is no system: nothing keeps it.
    let mut q = fresh();
    let file = q
        .create_volume(NAMED_SYSTEM, SYS, VolumeKind::File, ROOT, 1)
        .unwrap();
    q.commit(S).unwrap();
    assert_eq!(q.remove_volume(file), Ok(()));
}

/// `sys` (SYS, default) and `system/b2…` (TRY) at 1, `home` at 2.
fn rewindable() -> P {
    let mut p = two_systems();
    p.set_default_system(SYS).unwrap();
    p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(2 * S), Ok(2));
    p
}

#[test]
fn a_rewind_disarms_an_armed_trial_whenever_it_was_armed() {
    // Armed at the target root, and after it: the record cannot tell them apart.
    for armed_at in [2, 3] {
        let mut p = rewindable();
        if armed_at == 2 {
            p.arm_trial(TRY).unwrap();
        }
        p.create_volume("w", LATE, VolumeKind::File, ROOT, 1)
            .unwrap();
        assert_eq!(p.commit(3 * S), Ok(3));
        if armed_at == 3 {
            p.arm_trial(TRY).unwrap();
        }
        p.create_volume("x", [0xE6; 16], VolumeKind::File, ROOT, 1)
            .unwrap();
        assert_eq!(p.commit(4 * S), Ok(4));
        let before = p.install_record().unwrap();
        assert_eq!(before.trial, TrialState::Armed(TRY));
        let mut d = p.into_disk();
        // Opening the newest root writably is no rewind: nothing changes.
        d.start_attempts();
        let q = Pool::open_at(&mut d, 4, Mode::ReadWrite).unwrap();
        assert_eq!(q.install_record(), Some(before));
        drop(q);
        assert_eq!(writes(&mut d), 0);
        // A read-only look at the old root changes nothing either.
        d.start_attempts();
        let q = Pool::open_at(&mut d, 2, Mode::ReadOnly).unwrap();
        assert_eq!(q.install_record(), Some(before));
        drop(q);
        assert_eq!(writes(&mut d), 0);
        let mut q = Pool::open_at(&mut d, 2, Mode::ReadWrite).unwrap();
        assert_eq!(q.last_commit(), 2);
        let after = q.install_record().unwrap();
        assert_eq!(
            after,
            InstallRecord {
                generation: before.generation + 1,
                trial: TrialState::None,
                ..before
            }
        );
        assert_eq!(q.consume_trial(), Ok(None));
        let sys = vol_of(&mut q, NAMED_SYSTEM);
        assert_eq!(
            q.system_to_serve(None),
            served(SystemRole::Default, SYS, sys)
        );
        drop(q);
        let r = Pool::open(&mut d, Mode::ReadOnly).unwrap();
        assert_eq!(r.install_record(), Some(after));
    }
}

#[test]
fn a_rewind_clears_a_consumed_trial_only_when_the_root_lacks_its_system() {
    let mut p = fresh();
    sealed(&mut p, NAMED_SYSTEM, SYS);
    assert_eq!(p.commit(S), Ok(1));
    p.set_default_system(SYS).unwrap();
    p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(2 * S), Ok(2));
    sealed(&mut p, &staged_system_name(&TRY), TRY);
    assert_eq!(p.commit(3 * S), Ok(3));
    p.arm_trial(TRY).unwrap();
    assert_eq!(
        p.consume_trial().map(|t| t.map(|t| t.uuid())),
        Ok(Some(TRY))
    );
    p.create_volume("w", LATE, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(4 * S), Ok(4));
    let consumed = p.install_record().unwrap();
    let image = p.into_disk().image().to_vec();
    // The root holds the trial's system: the consumed trial stays, unwritten.
    let mut d = SimDisk::from_image(image.clone());
    let q = Pool::open_at(&mut d, 3, Mode::ReadWrite).unwrap();
    assert_eq!(q.install_record(), Some(consumed));
    drop(q);
    // It does not: cleared, the default kept.
    let mut d = SimDisk::from_image(image);
    let mut q = Pool::open_at(&mut d, 2, Mode::ReadWrite).unwrap();
    let after = q.install_record().unwrap();
    assert_eq!(after.trial, TrialState::None);
    assert_eq!(after.default_system, Some(SYS));
    assert_eq!(after.generation, consumed.generation + 1);
    assert_eq!(q.promote_trial(), Err(Error::Invalid));
    let sys = vol_of(&mut q, NAMED_SYSTEM);
    assert_eq!(
        q.system_to_serve(None),
        served(SystemRole::Default, SYS, sys)
    );
}

#[test]
fn a_rewind_to_a_root_without_the_default_is_refused_untouched() {
    let mut p = fresh();
    sealed(&mut p, NAMED_SYSTEM, SYS);
    assert_eq!(p.commit(S), Ok(1));
    p.set_default_system(SYS).unwrap();
    sealed(&mut p, &staged_system_name(&TRY), TRY);
    assert_eq!(p.commit(2 * S), Ok(2));
    p.arm_trial(TRY).unwrap();
    assert_eq!(
        p.consume_trial().map(|t| t.map(|t| t.uuid())),
        Ok(Some(TRY))
    );
    assert_eq!(p.promote_trial(), Ok(TRY));
    p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(3 * S), Ok(3));
    let mut d = p.into_disk();
    let before = d.image().to_vec();
    d.start_attempts();
    assert_eq!(
        Pool::open_at(&mut d, 1, Mode::ReadWrite).err(),
        Some(OpenError::Ineligible)
    );
    assert_eq!(writes(&mut d), 0);
    assert_eq!(d.image(), &before[..]);
    // The preview of that root says why.
    let mut ro = Pool::open_at(&mut d, 1, Mode::ReadOnly).unwrap();
    assert_eq!(
        ro.system_to_serve(None),
        Err(SystemError::Missing {
            role: SystemRole::Default,
            uuid: TRY
        })
    );
    drop(ro);
    // Choosing a default the old root holds first makes it eligible.
    let mut q = Pool::open(&mut d, Mode::ReadWrite).unwrap();
    q.set_default_system(SYS).unwrap();
    drop(q);
    let mut q = Pool::open_at(&mut d, 1, Mode::ReadWrite).unwrap();
    assert_eq!(q.last_commit(), 1);
    let sys = vol_of(&mut q, NAMED_SYSTEM);
    assert_eq!(
        q.system_to_serve(None),
        served(SystemRole::Default, SYS, sys)
    );
    // A root that holds the default was eligible all along.
    let mut p = fresh();
    sealed(&mut p, NAMED_SYSTEM, SYS);
    assert_eq!(p.commit(S), Ok(1));
    sealed(&mut p, &staged_system_name(&TRY), TRY);
    assert_eq!(p.commit(2 * S), Ok(2));
    p.set_default_system(TRY).unwrap();
    p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(3 * S), Ok(3));
    let q = Pool::open_at(p.into_disk(), 2, Mode::ReadWrite).unwrap();
    assert_eq!(q.last_commit(), 2);
    assert_eq!(q.install_record().unwrap().default_system, Some(TRY));
}

#[test]
fn a_refused_rewind_writes_nothing_even_with_a_trial_to_disarm() {
    // TRY is the default (a promoted trial) and SYS, the old default, is
    // armed as a trial: both committed and sealed in the newest root. Root
    // 1 lacks TRY. The refusal comes before the record would be reconciled
    // (the armed trial disarmed), so nothing is written.
    let mut p = fresh();
    sealed(&mut p, NAMED_SYSTEM, SYS);
    assert_eq!(p.commit(S), Ok(1));
    p.set_default_system(SYS).unwrap();
    sealed(&mut p, &staged_system_name(&TRY), TRY);
    assert_eq!(p.commit(2 * S), Ok(2));
    p.arm_trial(TRY).unwrap();
    assert_eq!(
        p.consume_trial().map(|t| t.map(|t| t.uuid())),
        Ok(Some(TRY))
    );
    assert_eq!(p.promote_trial(), Ok(TRY));
    p.arm_trial(SYS).unwrap();
    p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(3 * S), Ok(3));
    let armed = p.install_record().unwrap();
    assert_eq!(armed.default_system, Some(TRY));
    assert_eq!(armed.trial, TrialState::Armed(SYS));
    let mut d = p.into_disk();
    let before = d.image().to_vec();
    d.start_attempts();
    assert_eq!(
        Pool::open_at(&mut d, 1, Mode::ReadWrite).err(),
        Some(OpenError::Ineligible)
    );
    assert_eq!(writes(&mut d), 0);
    assert_eq!(d.image(), &before[..]);
    // The newest root and its record are as they were: the trial still armed.
    let q = Pool::open(&mut d, Mode::ReadOnly).unwrap();
    assert_eq!(q.last_commit(), 3);
    assert_eq!(q.install_record(), Some(armed));
}

#[test]
fn a_rewind_to_a_root_with_an_unusable_default_is_refused_untouched() {
    // Root 1 holds a file volume with the uuid the default later names; the
    // default itself, a committed sealed volume, came after it was removed.
    let mut p = fresh();
    sealed(&mut p, NAMED_SYSTEM, SYS);
    let decoy = p
        .create_volume("decoy", TRY, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(S), Ok(1));
    p.remove_volume(decoy).unwrap();
    assert_eq!(p.commit(2 * S), Ok(2));
    sealed(&mut p, &staged_system_name(&TRY), TRY);
    assert_eq!(p.commit(3 * S), Ok(3));
    p.set_default_system(TRY).unwrap();
    let record = p.install_record().unwrap();
    let mut d = p.into_disk();
    let before = d.image().to_vec();
    d.start_attempts();
    assert_eq!(
        Pool::open_at(&mut d, 1, Mode::ReadWrite).err(),
        Some(OpenError::Ineligible)
    );
    assert_eq!(writes(&mut d), 0);
    assert_eq!(d.image(), &before[..]);
    // The preview of that root says why: the uuid is there, but no system.
    let mut ro = Pool::open_at(&mut d, 1, Mode::ReadOnly).unwrap();
    let unusable = SystemError::Unusable {
        role: SystemRole::Default,
        uuid: TRY,
    };
    assert_eq!(ro.system_to_serve(None), Err(unusable));
    assert_eq!(
        ro.rewind_refusal(),
        Some(RewindRefusal {
            before_provisioning: false,
            awaiting_first_administrator: false,
            default_system: Some(unusable),
        })
    );
    drop(ro);
    let q = Pool::open(&mut d, Mode::ReadOnly).unwrap();
    assert_eq!(q.last_commit(), 3);
    assert_eq!(q.install_record(), Some(record));
}

#[test]
fn the_rewind_preview_names_every_reason_the_open_refuses() {
    // 1: `sys` (SYS, default). 2: provisioned. 3: TRY staged, then tried
    // and promoted. 4: newest.
    let mut p = fresh();
    sealed(&mut p, NAMED_SYSTEM, SYS);
    assert_eq!(p.commit(S), Ok(1));
    p.set_default_system(SYS).unwrap();
    p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    crate::pool::compat::put_accounts(&mut p);
    assert_eq!(p.commit(2 * S), Ok(2));
    assert_eq!(p.mark_provisioned(), Ok(2));
    sealed(&mut p, &staged_system_name(&TRY), TRY);
    assert_eq!(p.commit(3 * S), Ok(3));
    p.arm_trial(TRY).unwrap();
    assert!(p.consume_trial().unwrap().is_some());
    assert_eq!(p.promote_trial(), Ok(TRY));
    p.create_volume("w", LATE, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(4 * S), Ok(4));
    let image = p.into_disk().image().to_vec();
    let missing = Some(SystemError::Missing {
        role: SystemRole::Default,
        uuid: TRY,
    });
    let want = [
        Some(RewindRefusal {
            before_provisioning: true,
            awaiting_first_administrator: false,
            default_system: missing,
        }),
        Some(RewindRefusal {
            before_provisioning: false,
            awaiting_first_administrator: false,
            default_system: missing,
        }),
        None,
        None,
    ];
    for (commit, want) in (1..=4).zip(want) {
        let mut d = SimDisk::from_image(image.clone());
        d.start_attempts();
        let ro = Pool::open_at(&mut d, commit, Mode::ReadOnly).unwrap();
        assert_eq!(ro.last_commit(), commit);
        assert_eq!(ro.rewind_refusal(), want, "root {commit}");
        drop(ro);
        assert_eq!(writes(&mut d), 0);
        // The preview agrees with the writable open of the same root.
        let opened = Pool::open_at(&mut d, commit, Mode::ReadWrite);
        assert_eq!(
            opened.as_ref().err(),
            want.map(|_| &OpenError::Ineligible),
            "root {commit}"
        );
    }
    // The newest root is no rewind: its default is not checked, as the
    // writable open does not (only damage could leave it missing there).
    let mut ro = Pool::open(SimDisk::from_image(image.clone()), Mode::ReadOnly).unwrap();
    let record = ro.install.unwrap();
    ro.install = Some(InstallRecord {
        default_system: Some([0xEE; 16]),
        ..record
    });
    assert_eq!(ro.rewind_refusal(), None);
    let mut ro = Pool::open_at(SimDisk::from_image(image), 3, Mode::ReadOnly).unwrap();
    ro.install = Some(InstallRecord {
        default_system: Some([0xEE; 16]),
        ..record
    });
    assert_eq!(
        ro.rewind_refusal(),
        Some(RewindRefusal {
            before_provisioning: false,
            awaiting_first_administrator: false,
            default_system: Some(SystemError::Missing {
                role: SystemRole::Default,
                uuid: [0xEE; 16],
            }),
        })
    );
    // Without a default the root's systems are not checked: the pool is
    // unservable at every root (owner ruling 2026-12-19), the newest and
    // the rewound one alike, and a rewind does not make that worse.
    let mut p = two_systems();
    p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(2 * S), Ok(2));
    let image = p.into_disk().image().to_vec();
    let mut ro = Pool::open_at(SimDisk::from_image(image.clone()), 1, Mode::ReadOnly).unwrap();
    assert_eq!(ro.rewind_refusal(), None);
    assert_eq!(ro.system_to_serve(None), Err(SystemError::NoDefault));
    let mut ro = Pool::open(SimDisk::from_image(image.clone()), Mode::ReadOnly).unwrap();
    assert_eq!(ro.system_to_serve(None), Err(SystemError::NoDefault));
    let mut rw = Pool::open_at(SimDisk::from_image(image), 1, Mode::ReadWrite).unwrap();
    assert_eq!(rw.last_commit(), 1);
    assert_eq!(rw.system_to_serve(None), Err(SystemError::NoDefault));
}

/// For every root of `p`'s disk, each on a fresh copy: the preview on a
/// read-only open names a refusal exactly when the writable open of that
/// root is `Ineligible`, and the writable open succeeds otherwise. Answers
/// the refused roots.
fn refused_roots_agreeing_with_the_preview(p: P, history: &str) -> Vec<u64> {
    let newest = p.last_commit();
    let image = p.into_disk().image().to_vec();
    let mut refused = Vec::new();
    for commit in 1..=newest {
        let ro = Pool::open_at(SimDisk::from_image(image.clone()), commit, Mode::ReadOnly);
        let preview = ro.unwrap().rewind_refusal();
        let opened = Pool::open_at(SimDisk::from_image(image.clone()), commit, Mode::ReadWrite);
        let why = format!(
            "{history}, root {commit}: {preview:?}, {:?}",
            opened.as_ref().err()
        );
        if preview.is_some() {
            assert_eq!(opened.err(), Some(OpenError::Ineligible), "{why}");
            refused.push(commit);
        } else {
            assert!(opened.is_ok(), "{why}");
        }
    }
    refused
}

#[test]
fn the_preview_agrees_with_the_open_on_every_root_of_every_history() {
    // No default; provisioned at 2: only the boundary refuses.
    let mut p = fresh();
    sealed(&mut p, NAMED_SYSTEM, SYS);
    assert_eq!(p.commit(S), Ok(1));
    p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(2 * S), Ok(2));
    assert_eq!(p.mark_provisioned(), Ok(2));
    p.create_volume("w", LATE, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(3 * S), Ok(3));
    assert_eq!(
        refused_roots_agreeing_with_the_preview(p, "no default"),
        [1]
    );

    // Root 1 holds no system; `sys` (the default) from 2; provisioned at 3.
    let mut p = fresh();
    p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(S), Ok(1));
    sealed(&mut p, NAMED_SYSTEM, SYS);
    assert_eq!(p.commit(2 * S), Ok(2));
    p.set_default_system(SYS).unwrap();
    p.create_volume("w", LATE, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(3 * S), Ok(3));
    assert_eq!(p.mark_provisioned(), Ok(3));
    p.create_volume("x", [0xE6; 16], VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(4 * S), Ok(4));
    assert_eq!(
        refused_roots_agreeing_with_the_preview(p, "a root with no system"),
        [1, 2]
    );

    // The default (TRY) is a file volume at root 1 and missing at 2; not
    // provisioned.
    let mut p = fresh();
    sealed(&mut p, NAMED_SYSTEM, SYS);
    let decoy = p
        .create_volume("decoy", TRY, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(S), Ok(1));
    p.remove_volume(decoy).unwrap();
    assert_eq!(p.commit(2 * S), Ok(2));
    sealed(&mut p, &staged_system_name(&TRY), TRY);
    assert_eq!(p.commit(3 * S), Ok(3));
    p.set_default_system(TRY).unwrap();
    p.create_volume("w", LATE, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(4 * S), Ok(4));
    assert_eq!(
        refused_roots_agreeing_with_the_preview(p, "an unusable default"),
        [1, 2]
    );

    // A trial armed; root 1 lacks the default, root 2 holds it (and the
    // open there disarms the trial).
    let mut p = fresh();
    p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(S), Ok(1));
    sealed(&mut p, NAMED_SYSTEM, SYS);
    sealed(&mut p, &staged_system_name(&TRY), TRY);
    assert_eq!(p.commit(2 * S), Ok(2));
    p.set_default_system(SYS).unwrap();
    p.arm_trial(TRY).unwrap();
    p.create_volume("w", LATE, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(3 * S), Ok(3));
    assert_eq!(
        refused_roots_agreeing_with_the_preview(p, "an armed trial"),
        [1]
    );

    // A default at every root; provisioned at the newest.
    let mut p = two_systems();
    p.set_default_system(SYS).unwrap();
    p.create_volume("home", HOME, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(2 * S), Ok(2));
    assert_eq!(p.mark_provisioned(), Ok(2));
    assert_eq!(
        refused_roots_agreeing_with_the_preview(p, "provisioned at the newest"),
        [1]
    );
}

/// The armed pool of four commits: `sys` default and `system/b2…` at 1.
fn armed_four() -> (Vec<u8>, InstallRecord) {
    let mut p = rewindable();
    p.create_volume("w", LATE, VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(3 * S), Ok(3));
    p.arm_trial(TRY).unwrap();
    p.create_volume("x", [0xE6; 16], VolumeKind::File, ROOT, 1)
        .unwrap();
    assert_eq!(p.commit(4 * S), Ok(4));
    let armed = p.install_record().unwrap();
    (p.into_disk().image().to_vec(), armed)
}

#[test]
fn a_rewind_writes_the_record_first_in_order_and_reads_it_back() {
    let (image, _) = armed_four();
    let [a, b] = copies().map(|at| at * PAGE);
    let mut d = SimDisk::from_image(image);
    d.start_attempts();
    drop(Pool::open_at(&mut d, 2, Mode::ReadWrite).unwrap());
    let attempts = d.take_attempts();
    let first = attempts
        .iter()
        .position(|op| !matches!(op, Attempt::Read(..)))
        .unwrap();
    // Both current copies are read and checked before the first write.
    assert!(attempts[..first].contains(&Attempt::Read(a, BLOCK)));
    assert!(attempts[..first].contains(&Attempt::Read(b, BLOCK)));
    assert_eq!(
        attempts[first..first + 7],
        [
            Attempt::Write(a, BLOCK),
            Attempt::Flush,
            Attempt::Read(a, BLOCK),
            Attempt::Write(b, BLOCK),
            Attempt::Flush,
            Attempt::Read(b, BLOCK),
            Attempt::Read(a, BLOCK),
        ]
    );
    // Then the ring: slots go only after the record is durable.
    assert!(
        attempts[first + 7..]
            .iter()
            .any(|op| matches!(op, Attempt::Write(..)))
    );
}

#[test]
fn a_cut_during_a_rewind_never_leaves_the_old_root_with_an_armed_trial() {
    let (image, armed) = armed_four();
    let disarmed = InstallRecord {
        generation: armed.generation + 1,
        trial: TrialState::None,
        ..armed
    };
    let mut finished = false;
    for cut in 0..64u64 {
        for seed in 0..6 {
            let mut d = SimDisk::from_image(image.clone());
            d.arm_cut_after(cut);
            let opened = Pool::open_at(&mut d, 2, Mode::ReadWrite).map(drop);
            finished |= opened.is_ok();
            let cut_disk = d.power_cut(&mut Rng::new(seed));
            let q = Pool::open(cut_disk, Mode::ReadWrite).unwrap();
            let got = q.install_record().unwrap();
            assert!(got == armed || got == disarmed, "cut {cut} seed {seed}");
            if q.last_commit() < 4 {
                assert_eq!(got, disarmed, "cut {cut} seed {seed}");
            }
            if opened.is_ok() {
                assert_eq!((q.last_commit(), got), (2, disarmed));
            }
        }
        if finished {
            // The record's two writes, then the ring's: every cut was tried.
            assert!(cut > 2, "{cut}");
            break;
        }
    }
    assert!(finished);
}

#[test]
fn a_refused_record_write_stops_the_rewind_before_any_slot_goes() {
    let (image, armed) = armed_four();
    let [a, b] = copies();
    for (which, disarmed) in [(a, false), (b, true)] {
        let mut d = SimDisk::from_image(image.clone());
        d.fail_writes(which * PAGE, PAGE);
        assert_eq!(
            Pool::open_at(&mut d, 2, Mode::ReadWrite).err(),
            Some(OpenError::Disk(DiskError::Io))
        );
        d.heal_writes();
        let q = Pool::open(&mut d, Mode::ReadWrite).unwrap();
        assert_eq!(q.last_commit(), 4, "no slot dropped");
        let got = q.install_record().unwrap();
        assert_eq!(got.trial == TrialState::None, disarmed);
        if !disarmed {
            assert_eq!(got, armed);
        }
    }
}

/// KuraFS 6L-2b: the record a start reads before anything else, writing nothing. It answers
/// what the open reads (no default, a default, a trial; a damaged first copy recovered from
/// the second), and leaves to the open what it cannot read: a pool from before the record, or
/// a disk with no pool.
#[test]
fn the_record_is_read_before_the_open_and_nothing_is_written() {
    let mut no_default = two_systems().into_disk();
    let mut chosen = two_systems();
    chosen.set_default_system(SYS).unwrap();
    chosen.arm_trial(TRY).unwrap();
    let want = chosen.install_record().unwrap();
    let mut with_default = chosen.into_disk();
    for (d, default) in [(&mut no_default, None), (&mut with_default, Some(SYS))] {
        let before = d.image().to_vec();
        d.start_attempts();
        let record = crate::read_install_record(&mut *d).unwrap();
        assert_eq!(record.default_system, default);
        assert_eq!(writes(d), 0);
        assert_eq!(d.image(), &before[..]);
        let opened = Pool::open(&mut *d, Mode::ReadOnly).unwrap();
        assert_eq!(opened.install_record(), Some(record));
    }
    assert_eq!(
        crate::read_install_record(&mut with_default).map(|r| r.trial),
        Ok(want.trial)
    );
    // The first copy damaged: the second answers, as it does for the open.
    let [first, _] = copies();
    with_default.corrupt(first * PAGE + 100, &[0xff]);
    assert_eq!(crate::read_install_record(&mut with_default), Ok(want));
    // No copy that decodes (a pool from before the record): damaged, left to the open.
    let mut old = two_systems().into_disk();
    for at in copies() {
        old.write(at * PAGE, &[0; BLOCK]).unwrap();
    }
    assert!(matches!(
        crate::read_install_record(&mut old),
        Err(OpenError::Damaged(_))
    ));
    // A disk with no pool on it.
    assert_eq!(
        crate::read_install_record(&mut SimDisk::new(MIN_POOL_BYTES)),
        Err(OpenError::NotKura)
    );
}
