//! The start's system choice (6L-2b) on disposable pools: the first start of a boot consumes
//! and records, a restart serves the latched system and consumes nothing, a new boot serves
//! the default after a consumed trial, the fallback from a broken trial, read-only, no latch,
//! a damaged latch, and a pool with no default, which serves nothing.

use sumi_kurafs::format::install::Place;
use sumi_kurafs::sim::SimDisk;
use sumi_kurafs::{
    BLOCK, FormatOptions, Incompatibility, InstallRecord, Mode, NAMED_SYSTEM, ObjKind, Owner, Pool,
    ROOT_OBJ, SystemArch, SystemManifest, TrialState, VolId, VolumeKind, staged_system_name,
};
use sumi_kurafs_serve::{Fs, Node};
use sumi_proto::NOT_FOUND;
use sumi_proto::storage::latch::{Latch, decode, encode};

use super::*;

const NOW: u64 = 1_700_000_000_000_000_000;
const SYS: Guid = [0xa1; 16];
const TRY: Guid = [0xb2; 16];
const LATE: Guid = [0xd4; 16];
const ROOT: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o755,
};

/// `sys` (SYS) and the staged `system/b2…` (TRY), committed; `default` named if some.
fn pool(default: Option<Guid>) -> Pool<SimDisk> {
    let opts = FormatOptions {
        pool_uuid: [1; 16],
        device_uuid: [2; 16],
        install_uuid: [0x49; 16],
        now_ns: NOW,
    };
    let mut p = Pool::format(SimDisk::new(64 << 20), &opts).unwrap();
    for (name, uuid) in [
        (NAMED_SYSTEM.to_string(), SYS),
        (staged_system_name(&TRY), TRY),
        (staged_system_name(&LATE), LATE),
    ] {
        let vol = p
            .create_volume(&name, uuid, VolumeKind::Sealed, ROOT, NOW)
            .unwrap();
        put_manifest(&mut p, vol, compatible().as_bytes());
    }
    p.commit(NOW).unwrap();
    if let Some(d) = default {
        p.set_default_system(d).unwrap();
    }
    p
}

/// A manifest this system can try (6L-3b); the rescue tests use it too.
pub(crate) fn compatible() -> String {
    SystemManifest::for_arch(SystemArch::this().unwrap()).encode()
}

/// Put `bytes` as `vol`'s system manifest, `etc/system` (6L-3b), uncommitted. The rescue
/// tests use it too (one copy per crate: `sumi-kurafs` keeps its own, test-only, and
/// `sumi-kurafs-serve`'s tests theirs, as neither crate's tests are visible to another).
pub(crate) fn put_manifest(p: &mut Pool<SimDisk>, vol: VolId, bytes: &[u8]) {
    let etc = match p.lookup(vol, ROOT_OBJ, b"etc").unwrap() {
        Some(etc) => etc,
        None => p
            .create(vol, ROOT_OBJ, b"etc", ObjKind::Dir, ROOT, NOW)
            .unwrap(),
    };
    if p.lookup(vol, etc, b"system").unwrap().is_some() {
        p.unlink(vol, etc, b"system", NOW).unwrap();
    }
    let file = p
        .create(vol, etc, b"system", ObjKind::File, ROOT, NOW)
        .unwrap();
    p.write(vol, file, 0, bytes, NOW).unwrap();
}

fn fs_of(p: Pool<SimDisk>) -> Fs<SimDisk> {
    Fs::new(p, [1; 16], || Ok([4; 16]))
}

/// The same disk opened again in `mode`: the next process of the same boot, or a new boot.
fn reopen(fs: Fs<SimDisk>, mode: Mode) -> Fs<SimDisk> {
    fs_of(Pool::open(fs.into_pool().into_disk(), mode).unwrap())
}

fn vol(fs: &mut Fs<SimDisk>, uuid: Guid) -> VolId {
    let name = if uuid == SYS {
        NAMED_SYSTEM.to_string()
    } else {
        staged_system_name(&uuid)
    };
    fs.pool_mut().volume(&name).unwrap().unwrap()
}

fn trial(fs: &Fs<SimDisk>) -> TrialState {
    fs.pool().install_record().unwrap().trial
}

/// The latch bytes a start records, read back as the next start would.
fn latched(record: Option<[u8; LATCH_LEN]>) -> Option<Latch> {
    Some(decode(&record.expect("a choice to record")))
}

/// The latch was writable when probed. Failure to record the actual
/// trial must still stop handoff before the tree is published.
#[test]
fn no_trial_login_after_a_failed_latch_write() {
    for record in [encode_trial(TRY), encode(SYS)] {
        let mut warning = String::new();
        assert_eq!(
            record_choice(
                &record,
                |bytes| {
                    assert_eq!(*bytes, record);
                    Err("gone")
                },
                |s| warning.push_str(s),
            ),
            record == encode(SYS)
        );
        assert!(warning.contains("gone"));
        assert!(record_choice(&record, |_| Ok::<_, ()>(()), |_| panic!()));
    }
}

#[test]
fn a_first_start_consumes_the_trial_serves_it_and_records_it() {
    let mut p = pool(Some(SYS));
    p.arm_trial(TRY).unwrap();
    let mut fs = fs_of(p);
    let (record, lines) = start_system(&mut fs, Some(Latch::Empty));
    assert_eq!(latched(record), Some(Latch::Trial(TRY)));
    assert_eq!(fs.served_system(), Some(vol(&mut fs, TRY)));
    assert_eq!(trial(&fs), TrialState::Consumed(TRY));
    assert_eq!(
        lines,
        [format!(
            "serving trial system {} (consumed by this start)",
            hex(&TRY)
        )]
    );
    // `/sys` is the trial's root.
    let root = fs.system_root().unwrap();
    assert_eq!(
        root,
        Node::In {
            vol: vol(&mut fs, TRY),
            obj: ROOT_OBJ
        }
    );
}

/// The restart latch: within one boot a restarted `kurafsd` serves the system its first start
/// chose, consuming nothing; without the latch it would serve the default. With a trial armed
/// meanwhile (for the next boot, replacing the consumed one) the boot's trial is retained,
/// and a new boot (an empty latch) consumes the newly armed trial.
#[test]
fn a_restart_serves_the_latched_system_and_consumes_nothing() {
    let mut p = pool(Some(SYS));
    p.arm_trial(TRY).unwrap();
    let mut fs = fs_of(p);
    let (record, _) = start_system(&mut fs, Some(Latch::Empty));
    let latch = latched(record);
    for _ in 0..3 {
        fs = reopen(fs, Mode::ReadWrite);
        let (again, lines) = start_system(&mut fs, latch);
        assert_eq!(again, None, "a restart records nothing");
        assert_eq!(fs.served_system(), Some(vol(&mut fs, TRY)));
        assert_eq!(trial(&fs), TrialState::Consumed(TRY));
        assert_eq!(
            lines,
            [format!(
                "serving trial system {} (this boot's trial, again after a restart)",
                hex(&TRY)
            )]
        );
    }
    // A trial armed during this boot, for the next one: the boot's trial is retained.
    fs.pool_mut().arm_trial(LATE).unwrap();
    for _ in 0..2 {
        fs = reopen(fs, Mode::ReadWrite);
        let (again, lines) = start_system(&mut fs, latch);
        assert_eq!(again, None);
        assert_eq!(fs.served_system(), Some(vol(&mut fs, TRY)));
        assert_eq!(trial(&fs), TrialState::Armed(LATE));
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].starts_with(&format!("serving system {} again", hex(&TRY))),
            "{lines:?}"
        );
    }
    // Without the latch: the default, and still nothing consumed.
    let mut fs = reopen(fs, Mode::ReadWrite);
    let (none, lines) = start_system(&mut fs, None);
    assert_eq!(none, None);
    assert_eq!(fs.served_system(), Some(vol(&mut fs, SYS)));
    assert_eq!(trial(&fs), TrialState::Armed(LATE));
    assert!(
        lines.is_empty(),
        "no latch is `latch_to_use`'s line: {lines:?}"
    );
    // The next boot: an empty latch consumes the new trial.
    let mut fs = reopen(fs, Mode::ReadWrite);
    let (record, _) = start_system(&mut fs, Some(Latch::Empty));
    assert_eq!(latched(record), Some(Latch::Trial(LATE)));
    assert_eq!(fs.served_system(), Some(vol(&mut fs, LATE)));
    assert_eq!(trial(&fs), TrialState::Consumed(LATE));
}

/// A trial boots once: the next boot's first start consumes nothing and records the default,
/// and its restarts serve the default too.
#[test]
fn a_new_boot_serves_the_default_after_a_consumed_trial() {
    let mut p = pool(Some(SYS));
    p.arm_trial(TRY).unwrap();
    let mut fs = fs_of(p);
    start_system(&mut fs, Some(Latch::Empty));
    let mut fs = reopen(fs, Mode::ReadWrite);
    let (record, lines) = start_system(&mut fs, Some(Latch::Empty));
    assert_eq!(latched(record), Some(Latch::System(SYS)));
    assert!(lines.is_empty(), "the default is served quietly: {lines:?}");
    assert_eq!(fs.served_system(), Some(vol(&mut fs, SYS)));
    assert_eq!(trial(&fs), TrialState::Consumed(TRY));
    let mut fs = reopen(fs, Mode::ReadWrite);
    let (again, lines) = start_system(&mut fs, latched(record));
    assert_eq!((again, lines.len()), (None, 0));
    assert_eq!(fs.served_system(), Some(vol(&mut fs, SYS)));
}

/// Owner ruling 2026-12-19 (K-L2 ruling 10): no default serves nothing, whatever the latch,
/// and the line carries `NoDefault`'s text, which says to recreate the disk; nothing is
/// recorded, and `/sys` has no root, so its publish is refused.
#[test]
fn without_a_default_nothing_is_served_and_the_line_says_to_recreate() {
    for latch in [
        Some(Latch::Empty),
        Some(Latch::System(SYS)),
        Some(Latch::System(TRY)),
        Some(Latch::Trial(TRY)),
        None,
    ] {
        let mut fs = fs_of(pool(None));
        let (record, lines) = start_system(&mut fs, latch);
        assert_eq!(record, None, "{latch:?}");
        assert_eq!(fs.served_system(), None);
        assert_eq!(fs.system_root(), Err(NOT_FOUND));
        let want = format!("no system served as /sys: {}", SystemError::NoDefault);
        assert!(want.contains("must be recreated"));
        assert_eq!(lines.last(), Some(&want), "{latch:?}");
        assert_eq!(lines.iter().filter(|l| l.contains("recreated")).count(), 1);
    }
    // Left untouched: not even asked to consume.
    let mut p = pool(None);
    assert_eq!(choose(&mut p, Some(Latch::Empty)).consumed, None);
}

/// A consumed trial that cannot be served falls back to the default (the recovery spec's "a
/// failed trial returns to the previous safe default"), which is recorded, so the boot's
/// restarts serve the default too.
#[test]
fn a_broken_trial_falls_back_to_the_default_and_records_it() {
    let mut p = pool(Some(SYS));
    p.arm_trial(TRY).unwrap();
    // A second live volume with the trial's uuid makes it ambiguous: unusable.
    p.create_volume("twin", TRY, VolumeKind::Sealed, ROOT, NOW)
        .unwrap();
    p.commit(NOW + 1).unwrap();
    let mut fs = fs_of(p);
    let (record, lines) = start_system(&mut fs, Some(Latch::Empty));
    assert_eq!(latched(record), Some(Latch::System(SYS)));
    assert_eq!(fs.served_system(), Some(vol(&mut fs, SYS)));
    let broken = SystemError::Unusable {
        role: SystemRole::Trial,
        uuid: TRY,
    };
    assert_eq!(
        lines,
        [format!(
            "trial not served: {broken}; serving the default system"
        )]
    );
    assert_eq!(trial(&fs), TrialState::Consumed(TRY));
}

/// The same disk with its record's trial forged to `state` in both copies (no tool arms a
/// trial without a volume, but a disk can hold one), opened writable as the next start would.
fn forge_trial(p: Pool<SimDisk>, state: TrialState) -> Pool<SimDisk> {
    forge(p, |r| InstallRecord {
        generation: r.generation + 1,
        trial: state,
        ..r
    })
}

/// The same disk with its record changed by `change` in both copies, opened writable.
fn forge(p: Pool<SimDisk>, change: impl FnOnce(InstallRecord) -> InstallRecord) -> Pool<SimDisk> {
    let was = p.install_record().unwrap();
    let forged = change(was);
    let place = Place {
        pool: [1; 16],
        blocks: (64 << 20) / BLOCK as u64,
    };
    let mut image = p.into_disk().image().to_vec();
    for at in place.copies().unwrap() {
        let page = &mut image[at as usize * BLOCK..][..BLOCK];
        let copy = InstallRecord::decode(place, at, (&*page).try_into().unwrap());
        assert_eq!(copy, Ok(was), "the copy at {at} is the pool's");
        page.copy_from_slice(&forged.encode(place, at).unwrap());
    }
    let p = Pool::open(SimDisk::from_image(image), Mode::ReadWrite).unwrap();
    assert_eq!(p.install_record(), Some(forged));
    p
}

/// A trial whose volume is gone (`Missing`) falls back to the default like an unusable one:
/// consumed, the default served and recorded, so the boot's restarts serve the default too.
#[test]
fn a_missing_trial_falls_back_to_the_default_and_records_it() {
    const GONE: Guid = [0xe5; 16];
    let mut fs = fs_of(forge_trial(pool(Some(SYS)), TrialState::Armed(GONE)));
    let (record, lines) = start_system(&mut fs, Some(Latch::Empty));
    assert_eq!(latched(record), Some(Latch::System(SYS)));
    assert_eq!(fs.served_system(), Some(vol(&mut fs, SYS)));
    assert_eq!(trial(&fs), TrialState::Consumed(GONE));
    let gone = SystemError::Missing {
        role: SystemRole::Trial,
        uuid: GONE,
    };
    assert_eq!(
        lines,
        [format!(
            "trial not served: {gone}; serving the default system"
        )]
    );
    let mut fs = reopen(fs, Mode::ReadWrite);
    let (again, lines) = start_system(&mut fs, latched(record));
    assert_eq!((again, lines.len()), (None, 0));
    assert_eq!(fs.served_system(), Some(vol(&mut fs, SYS)));
}

/// 6L-3b: a trial this system cannot use is never booted. Armed while compatible, its manifest
/// then says another architecture (or, armed by a build before 6L-3b, it has none): the start
/// consumes it, falls back to the default and records that, as for any failed trial; the
/// boot's restarts serve the default too, and the trial stays consumed.
#[test]
fn an_incompatible_trial_falls_back_to_the_default_and_records_it() {
    let other = match SystemArch::this().unwrap() {
        SystemArch::X86_64 => SystemArch::Aarch64,
        SystemArch::Aarch64 => SystemArch::X86_64,
    };
    let manifests = [
        (
            SystemManifest::for_arch(other).encode(),
            Incompatibility::Arch(other),
        ),
        (String::new(), Incompatibility::NoManifest),
    ];
    for (manifest, why) in manifests {
        let mut p = pool(Some(SYS));
        p.arm_trial(TRY).unwrap();
        let tried = p.volume(&staged_system_name(&TRY)).unwrap().unwrap();
        if manifest.is_empty() {
            let etc = p.lookup(tried, ROOT_OBJ, b"etc").unwrap().unwrap();
            p.unlink(tried, etc, b"system", NOW).unwrap();
        } else {
            put_manifest(&mut p, tried, manifest.as_bytes());
        }
        p.commit(NOW + 1).unwrap();
        let mut fs = fs_of(p);
        let (record, lines) = start_system(&mut fs, Some(Latch::Empty));
        assert_eq!(latched(record), Some(Latch::System(SYS)), "{why:?}");
        assert_eq!(fs.served_system(), Some(vol(&mut fs, SYS)));
        assert_eq!(trial(&fs), TrialState::Consumed(TRY));
        let refused = SystemError::Incompatible {
            role: SystemRole::Trial,
            uuid: TRY,
            why,
        };
        assert_eq!(
            lines,
            [format!(
                "trial not served: {refused}; serving the default system"
            )]
        );
        let mut fs = reopen(fs, Mode::ReadWrite);
        let (again, lines) = start_system(&mut fs, latched(record));
        assert_eq!((again, lines.len()), (None, 0));
        assert_eq!(fs.served_system(), Some(vol(&mut fs, SYS)));
        // The next boot serves the default: the trial was consumed.
        let mut fs = reopen(fs, Mode::ReadWrite);
        let (next, _) = start_system(&mut fs, Some(Latch::Empty));
        assert_eq!(latched(next), Some(Latch::System(SYS)));
    }
}

/// The latch `choose` is given: none without one; an unreadable one is none; a recorded or
/// damaged one as it reads, never probed; an empty one only once a write of zeros over it
/// succeeded, else none (as `init` lends it to every start after the first), so a start that
/// could not record its choice consumes nothing. Each case without a latch is one line.
#[test]
fn an_empty_latch_counts_only_once_it_is_proved_writable() {
    let never = || -> Result<(), &str> { panic!("probed a latch that is not empty") };
    assert_eq!(
        latch_to_use::<&str>(None, never),
        (
            None,
            Some("no boot latch (none was lent): no trial is started this boot".into())
        )
    );
    let (held, line) = latch_to_use(Some(Err("gone")), never);
    assert_eq!(held, None);
    assert_eq!(
        line.as_deref(),
        Some("no boot latch (unreadable: \"gone\"): no trial is started this boot")
    );
    assert_eq!(
        latch_to_use(Some(Ok(encode(TRY))), never),
        (Some(Latch::System(TRY)), None)
    );
    assert_eq!(
        latch_to_use(Some(Ok(encode_trial(TRY))), never),
        (Some(Latch::Trial(TRY)), None)
    );
    let mut damaged = encode(TRY);
    damaged[1] = 1;
    assert_eq!(
        latch_to_use(Some(Ok(damaged)), never),
        (Some(Latch::Damaged), None)
    );
    let mut probed = 0;
    let empty = [0; sumi_proto::storage::latch::LATCH_LEN];
    let got = latch_to_use::<&str>(Some(Ok(empty)), || {
        probed += 1;
        Ok(())
    });
    assert_eq!((got, probed), ((Some(Latch::Empty), None), 1));
    let (held, line) = latch_to_use(Some(Ok(empty)), || Err("denied"));
    assert_eq!(held, None);
    assert_eq!(
        line.as_deref(),
        Some("no boot latch (empty and not writable: \"denied\"): no trial is started this boot")
    );
    // What the start does with it: an armed trial stays armed, the default is served.
    let mut p = pool(Some(SYS));
    p.arm_trial(TRY).unwrap();
    let mut fs = fs_of(p);
    let (record, _) = start_system(&mut fs, held);
    assert_eq!(record, None, "nothing to record without a latch");
    assert_eq!(fs.served_system(), Some(vol(&mut fs, SYS)));
    assert_eq!(trial(&fs), TrialState::Armed(TRY));
}

/// The boot scripts wait for the first line exactly; a start that serves no system says so.
#[test]
fn the_serving_line_names_sys_only_when_a_system_is_served() {
    assert_eq!(serving_line(true), "serving /sys /bin /usr /applications");
    let none = serving_line(false);
    assert!(!none.contains("serving /sys"), "{none}");
    assert!(none.contains("no system"), "{none}");
    let unrecorded = unrecorded_line("denied");
    assert!(
        unrecorded.contains("empty and read-only, starts no trial and serves the default"),
        "{unrecorded}"
    );
}

/// A consume refused before its first write (here a generation that cannot grow) starts no
/// trial: the recovery spec's "a failed or uncertain consume prevents handoff". The trial
/// stays armed, for the next boot, and the default is served and recorded, with one line.
#[test]
fn a_consume_refused_before_writing_hands_off_no_trial_and_serves_the_default() {
    let mut p = pool(Some(SYS));
    p.arm_trial(TRY).unwrap();
    let p = forge(p, |r| InstallRecord {
        generation: u64::MAX,
        ..r
    });
    let mut fs = fs_of(p);
    let choice = choose(fs.pool_mut(), Some(Latch::Empty));
    assert_eq!(choice.consumed, Some(Err(Error::ReadOnly)));
    assert_eq!(choice.record, Some(SYS));
    assert_eq!(choice.fell_back, None);
    assert_eq!(trial(&fs), TrialState::Armed(TRY));
    assert!(!fs.pool().is_failed());
    let mut fs = reopen(fs, Mode::ReadWrite);
    let (record, lines) = start_system(&mut fs, Some(Latch::Empty));
    assert_eq!(latched(record), Some(Latch::System(SYS)));
    assert_eq!(fs.served_system(), Some(vol(&mut fs, SYS)));
    assert_eq!(trial(&fs), TrialState::Armed(TRY));
    assert_eq!(
        lines,
        ["the trial selector could not be consumed: ReadOnly"]
    );
}

/// A first start whose default is missing or unusable serves nothing, records nothing, and
/// says so in one line; no trial is involved, so no fallback line.
#[test]
fn a_broken_default_serves_nothing_and_latches_nothing() {
    const GONE: Guid = [0xe5; 16];
    let mut twin = pool(Some(SYS));
    twin.create_volume("twin", SYS, VolumeKind::Sealed, ROOT, NOW)
        .unwrap();
    twin.commit(NOW + 1).unwrap();
    let missing = forge(pool(Some(SYS)), |r| InstallRecord {
        default_system: Some(GONE),
        ..r
    });
    for (p, why) in [
        (
            twin,
            SystemError::Unusable {
                role: SystemRole::Default,
                uuid: SYS,
            },
        ),
        (
            missing,
            SystemError::Missing {
                role: SystemRole::Default,
                uuid: GONE,
            },
        ),
    ] {
        let mut fs = fs_of(p);
        let (record, lines) = start_system(&mut fs, Some(Latch::Empty));
        assert_eq!(record, None);
        assert_eq!(fs.served_system(), None);
        assert_eq!(lines, [format!("no system served as /sys: {why}")]);
        assert!(!lines[0].contains("trial not served"));
    }
}

/// Owner ruling 2026-12-19: a pool with no default system, or no record, cannot be served at
/// all, so the start stops before choosing; a pool with a default can.
#[test]
fn only_a_pool_with_a_default_is_servable() {
    assert_eq!(unservable(&pool(None)), Some(SystemError::NoDefault));
    assert_eq!(unservable(&pool(Some(SYS))), None);
    let mut armed = pool(Some(SYS));
    armed.arm_trial(TRY).unwrap();
    assert_eq!(unservable(&armed), None);
}

/// A read-only mount cannot consume: it serves the default and records it; the armed trial
/// stays armed.
#[test]
fn a_read_only_start_serves_the_default_and_consumes_nothing() {
    let mut p = pool(Some(SYS));
    p.arm_trial(TRY).unwrap();
    let mut fs = reopen(fs_of(p), Mode::ReadOnly);
    let choice = choose(fs.pool_mut(), Some(Latch::Empty));
    assert_eq!(choice.consumed, None);
    assert_eq!(choice.record, Some(SYS));
    let (record, lines) = start_system(&mut fs, Some(Latch::Empty));
    assert_eq!(
        (latched(record), lines.len()),
        (Some(Latch::System(SYS)), 0)
    );
    assert_eq!(fs.served_system(), Some(vol(&mut fs, SYS)));
    assert_eq!(trial(&fs), TrialState::Armed(TRY));
}

/// No latch: the default, and an armed trial is not consumed (its answer could not survive a
/// restart); a damaged latch serves nothing.
#[test]
fn no_latch_starts_no_trial_and_a_damaged_one_serves_nothing() {
    let mut p = pool(Some(SYS));
    p.arm_trial(TRY).unwrap();
    let mut fs = fs_of(p);
    let choice = choose(fs.pool_mut(), None);
    assert_eq!(choice.consumed, None);
    assert_eq!(choice.record, None);
    assert_eq!(trial(&fs), TrialState::Armed(TRY));
    let (record, _) = start_system(&mut fs, None);
    assert_eq!(record, None);
    assert_eq!(fs.served_system(), Some(vol(&mut fs, SYS)));
    assert_eq!(trial(&fs), TrialState::Armed(TRY));

    let mut fs = reopen(fs, Mode::ReadWrite);
    let (record, lines) = start_system(&mut fs, Some(Latch::Damaged));
    assert_eq!(record, None);
    assert_eq!(fs.served_system(), None);
    assert_eq!(trial(&fs), TrialState::Armed(TRY));
    assert_eq!(
        lines,
        ["no system served as /sys: the boot latch holds bytes no start writes"]
    );
}

/// A restart keeps the boot's system when the record names another default meanwhile (that
/// waits for the next boot), and serves a promoted trial as the default; a latched system
/// that is no longer a usable sealed volume serves nothing, never a swap.
#[test]
fn a_restart_keeps_the_boots_system_whatever_the_record_names_since() {
    let mut fs = fs_of(pool(Some(SYS)));
    let (record, _) = start_system(&mut fs, Some(Latch::Empty));
    assert_eq!(latched(record), Some(Latch::System(SYS)));
    fs.pool_mut().set_default_system(TRY).unwrap();
    let mut fs = reopen(fs, Mode::ReadWrite);
    let (_, lines) = start_system(&mut fs, latched(record));
    assert_eq!(fs.served_system(), Some(vol(&mut fs, SYS)));
    assert_eq!(lines.len(), 1);
    assert!(lines[0].starts_with(&format!("serving system {} again", hex(&SYS))));
    // The next boot serves the new default.
    let mut fs = reopen(fs, Mode::ReadWrite);
    let (record, _) = start_system(&mut fs, Some(Latch::Empty));
    assert_eq!(latched(record), Some(Latch::System(TRY)));
    // A latched system the pool no longer has, or one that is no system, serves nothing.
    for (gone, want) in [
        (
            [0xee; 16],
            SystemError::Missing {
                role: SystemRole::Retained,
                uuid: [0xee; 16],
            },
        ),
        (
            [0x33; 16],
            SystemError::Unusable {
                role: SystemRole::Retained,
                uuid: [0x33; 16],
            },
        ),
    ] {
        let mut fs = reopen(fs_of(pool(Some(SYS))), Mode::ReadWrite);
        fs.pool_mut()
            .create_volume("home/a", [0x33; 16], VolumeKind::File, ROOT, NOW)
            .unwrap();
        let (record, lines) = start_system(&mut fs, Some(Latch::System(gone)));
        assert_eq!((record, fs.served_system()), (None, None));
        assert_eq!(lines, [format!("no system served as /sys: {want}")]);
    }

    let mut p = pool(Some(SYS));
    p.arm_trial(TRY).unwrap();
    let mut fs = fs_of(p);
    let (record, _) = start_system(&mut fs, Some(Latch::Empty));
    assert_eq!(fs.pool_mut().promote_trial(), Ok(TRY));
    let mut fs = reopen(fs, Mode::ReadWrite);
    let (_, lines) = start_system(&mut fs, latched(record));
    assert_eq!(fs.served_system(), Some(vol(&mut fs, TRY)));
    assert!(lines.is_empty(), "{lines:?}");
}
