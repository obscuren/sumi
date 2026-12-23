//! The trial compatibility check (6L-3b) on disposable pools: the manifest's
//! one byte form, every reason a system is refused (architecture, format,
//! feature bits, no manifest, an unreadable or malformed one), and the one
//! predicate applied by the list, the try, the keep, the arming and the
//! start, each refusal writing nothing.
use super::*;
use crate::btree::NodeCache;
use crate::format::history::{Guid, SNAPSHOT_RO};
use crate::format::install::{INSTALL_INCOMPAT, InstallRecord, TrialState};
use crate::sim::{Attempt, SimDisk};
use crate::{
    BLOCK, Compatibility, FormatOptions, MIN_POOL_BYTES, Mode, NAMED_SYSTEM, Owner, ServedSystem,
    StartedTrial, SystemEntry, SystemError, SystemRole, TrialChoice, TrialError, TrialRefusal,
    VolumeKind, staged_system_name,
};
use alloc::{format, string::String, vec::Vec};

const SYS: Guid = [0xA1; 16];
const TRY: Guid = [0xB2; 16];
const ROOT: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o755,
};
const S: u64 = 1_000_000_000;
type P = Pool<SimDisk>;

fn other_arch() -> SystemArch {
    match SystemArch::this().unwrap() {
        SystemArch::X86_64 => SystemArch::Aarch64,
        SystemArch::Aarch64 => SystemArch::X86_64,
    }
}

fn wrong_arch() -> SystemManifest {
    SystemManifest {
        arch: other_arch(),
        ..this_manifest()
    }
}

/// `sys` (SYS, the default, without a manifest, as xtask makes it today)
/// and the staged TRY holding `manifest` (none for `None`), committed at 1.
fn pool_with(manifest: Option<&[u8]>) -> P {
    let opts = FormatOptions {
        pool_uuid: [0x11; 16],
        device_uuid: [0x22; 16],
        install_uuid: [0x49; 16],
        now_ns: 1,
    };
    let mut p = Pool::format(SimDisk::new(MIN_POOL_BYTES), &opts).unwrap();
    p.create_volume(NAMED_SYSTEM, SYS, VolumeKind::Sealed, ROOT, 1)
        .unwrap();
    let vol = p
        .create_volume(&staged_system_name(&TRY), TRY, VolumeKind::Sealed, ROOT, 1)
        .unwrap();
    if let Some(bytes) = manifest {
        put_manifest(&mut p, vol, bytes);
    }
    assert_eq!(p.commit(S), Ok(1));
    p.set_default_system(SYS).unwrap();
    p
}

fn try_vol(p: &mut P) -> VolId {
    p.volume(&staged_system_name(&TRY)).unwrap().unwrap()
}

fn writes(d: &mut SimDisk) -> usize {
    d.take_attempts()
        .iter()
        .filter(|a| !matches!(a, Attempt::Read(..)))
        .count()
}

fn record(p: &P) -> InstallRecord {
    p.install_record().unwrap()
}

/// TRY's row in the list (the default's is never checked).
fn listed(p: &mut P) -> SystemEntry {
    let list = p.systems().unwrap();
    assert!(list[0].default);
    assert_eq!(list[0].compatibility, Compatibility::NotChecked);
    list.into_iter().find(|e| e.uuid == TRY).unwrap()
}

/// TRY is refused with `why` by the list, the try (previewed and chosen)
/// and `arm_trial`, each writing nothing.
fn refused_everywhere(p: &mut P, why: Incompatibility) {
    let entry = listed(p);
    assert!(entry.usable);
    assert_eq!(entry.compatibility, Compatibility::Incompatible(why));
    let before = record(p);
    let refusal = TrialRefusal::Incompatible(TRY, why);
    p.disk_mut().start_attempts();
    assert_eq!(p.trial_refusal(TrialChoice::Try(TRY)), Some(refusal));
    assert_eq!(
        p.choose_trial(TrialChoice::Try(TRY), &before),
        Err(TrialError::Refused(refusal))
    );
    assert_eq!(p.arm_trial(TRY), Err(Error::Invalid));
    assert_eq!(writes(p.disk_mut()), 0);
    assert_eq!(record(p), before);
    assert!(!p.is_failed());
}

/// A pool whose TRY was armed while compatible, then rewritten with
/// `manifest` and committed (a trial armed before 6L-3b, or a system
/// changed since), then consumed by a start. Answers the start's token.
fn consumed_then(manifest: &[u8]) -> (P, StartedTrial) {
    let mut p = pool_with(Some(this_manifest().encode().as_bytes()));
    p.arm_trial(TRY).unwrap();
    let vol = try_vol(&mut p);
    put_manifest(&mut p, vol, manifest);
    p.commit(2 * S).unwrap();
    let started = p.consume_trial().unwrap().unwrap();
    (p, started)
}

#[test]
fn the_manifest_has_one_byte_form_and_nothing_else_decodes() {
    let m = SystemManifest {
        arch: SystemArch::X86_64,
        format: 0x0001_0006,
        incompat: 3,
        ro_compat: 0x1ff,
        data: 1,
    };
    let text = "sumi system manifest 2\narch x86_64\nformat 00010006\n\
                incompat 0000000000000003\nro_compat 00000000000001ff\ndata 00000001\n";
    assert_eq!(m.encode(), text);
    assert_eq!(SystemManifest::decode(text.as_bytes()), Some(m));
    let arm = SystemManifest {
        arch: SystemArch::Aarch64,
        ..m
    };
    assert_eq!(SystemManifest::decode(arm.encode().as_bytes()), Some(arm));
    assert!(arm.encode().contains("\narch aarch64\n"));
    // xtask's manifest: this engine's format and feature bits.
    let built = SystemManifest::for_arch(SystemArch::Aarch64);
    assert_eq!(built.arch, SystemArch::Aarch64);
    assert_eq!(built.data, 1);
    assert_eq!(built.format, FORMAT_VERSION);
    assert_eq!(built.incompat, KNOWN_INCOMPAT);
    assert_eq!(built.ro_compat, KNOWN_RO_COMPAT);
    assert_eq!(built.incompat & INSTALL_INCOMPAT, INSTALL_INCOMPAT);
    assert!(built.encode().len() <= MANIFEST_MAX);
    assert_eq!(MANIFEST_PATH, "etc/system");
    assert_eq!((MANIFEST_DIR, MANIFEST_FILE), (&b"etc"[..], &b"system"[..]));
    let bad = [
        String::new(),
        text.replace("manifest 2", "manifest 1"),
        text.replace("manifest 2", "manifest 1")
            .replace("data 00000001\n", ""),
        text.replace("data 00000001\n", ""),
        text.replace("data 00000001", "data 1"),
        text.replace("x86_64", "riscv64"),
        text.replace("x86_64", "X86_64"),
        text.replace("00010006", "10006"),
        text.replace("00010006", "000010006"),
        text.replace("00000000000001ff", "00000000000001FF"),
        text.replace("0000000000000003", "+000000000000003"),
        text.replace("ro_compat ", "ro_compat  "),
        text.replace("incompat", "Incompat"),
        text.replace('\n', "\r\n"),
        text.trim_end().into(),
        format!("{text}\n"),
        format!("{text}extra 1\n"),
        format!(" {text}"),
        text.lines()
            .filter(|l| !l.starts_with("format"))
            .map(|l| format!("{l}\n"))
            .collect(),
        format!("{}\n", "x".repeat(MANIFEST_MAX)),
    ];
    for b in &bad {
        assert_eq!(SystemManifest::decode(b.as_bytes()), None, "{b:?}");
    }
    assert_eq!(SystemManifest::decode(&[0xff; 40]), None);
}

#[test]
fn the_judgement_covers_architecture_format_and_both_sides_of_the_feature_bits() {
    let m = this_manifest();
    let (fmt, inc, ro) = (FORMAT_VERSION, REQUIRED_INCOMPAT, SNAPSHOT_RO);
    assert_eq!(judge(&m, fmt, inc, ro), Ok(()));
    assert_eq!(judge(&m, fmt, inc, 0), Ok(()));
    assert_eq!(
        judge(&wrong_arch(), fmt, inc, ro),
        Err(Incompatibility::Arch(other_arch()))
    );
    let older = SystemManifest {
        format: 0x0001_0005,
        ..m
    };
    assert_eq!(
        judge(&older, fmt, inc, ro),
        Err(Incompatibility::Format(0x0001_0005))
    );
    // The pool's revision counts too, not only this engine's.
    assert_eq!(
        judge(&m, 0x0001_0007, inc, ro),
        Err(Incompatibility::Format(FORMAT_VERSION))
    );
    // And this engine's: a system and pool of a revision it does not write.
    let later = SystemManifest {
        format: 0x0001_0007,
        ..m
    };
    assert_eq!(
        judge(&later, 0x0001_0007, inc, ro),
        Err(Incompatibility::Format(0x0001_0007))
    );
    // Bits the system declares that this system does not read.
    let newer = SystemManifest {
        incompat: m.incompat | 1 << 9,
        ro_compat: m.ro_compat | 1 << 62,
        ..m
    };
    assert_eq!(
        judge(&newer, fmt, inc, ro),
        Err(Incompatibility::UnknownFeatures {
            incompat: 1 << 9,
            ro_compat: 1 << 62
        })
    );
    let ro_only = SystemManifest {
        ro_compat: m.ro_compat | 1 << 61,
        ..m
    };
    assert_eq!(
        judge(&ro_only, fmt, inc, ro),
        Err(Incompatibility::UnknownFeatures {
            incompat: 0,
            ro_compat: 1 << 61
        })
    );
    // Bits the pool carries that the system does not read: a build from
    // before the installation record (6L-1), and one without snapshots.
    let before_record = SystemManifest {
        incompat: m.incompat & !INSTALL_INCOMPAT,
        ..m
    };
    assert_eq!(
        judge(&before_record, fmt, inc, ro),
        Err(Incompatibility::MissingFeatures {
            incompat: INSTALL_INCOMPAT,
            ro_compat: 0
        })
    );
    let no_snapshots = SystemManifest {
        ro_compat: m.ro_compat & !SNAPSHOT_RO,
        ..m
    };
    assert_eq!(judge(&no_snapshots, fmt, inc, 0), Ok(()));
    assert_eq!(
        judge(&no_snapshots, fmt, inc, ro),
        Err(Incompatibility::MissingFeatures {
            incompat: 0,
            ro_compat: SNAPSHOT_RO
        })
    );
}

#[test]
fn a_compatible_system_is_listed_tried_armed_started_and_kept() {
    let mut p = pool_with(Some(this_manifest().encode().as_bytes()));
    let vol = try_vol(&mut p);
    assert_eq!(p.compatibility(vol), Ok(()));
    assert_eq!(listed(&mut p).compatibility, Compatibility::Compatible);
    assert_eq!(p.trial_refusal(TrialChoice::Try(TRY)), None);
    let seen = record(&p);
    assert_eq!(p.choose_trial(TrialChoice::Try(TRY), &seen), Ok(TRY));
    assert_eq!(record(&p).trial, TrialState::Armed(TRY));
    let started = p.consume_trial().unwrap().unwrap();
    let trial = Ok(ServedSystem {
        role: SystemRole::Trial,
        uuid: TRY,
        vol,
    });
    assert_eq!(p.system_to_serve(Some(&started)), trial);
    assert_eq!(p.system_to_serve_again(TRY), trial);
    // A restart checks no role: the default `sys` has no manifest.
    let sys = p.volume(NAMED_SYSTEM).unwrap().unwrap();
    let default = |role| {
        Ok(ServedSystem {
            role,
            uuid: SYS,
            vol: sys,
        })
    };
    assert_eq!(p.system_to_serve_again(SYS), default(SystemRole::Default));
    assert_eq!(p.trial_refusal(TrialChoice::Keep), None);
    let seen = record(&p);
    assert_eq!(p.choose_trial(TrialChoice::Keep, &seen), Ok(TRY));
    assert_eq!(record(&p).default_system, Some(TRY));
    // Kept, it is the default: no longer checked. The old default, `sys`,
    // has no manifest and is refused as a trial.
    let list = p.systems().unwrap();
    assert_eq!(list[0].uuid, TRY);
    assert_eq!(list[0].compatibility, Compatibility::NotChecked);
    assert_eq!(
        list[1].compatibility,
        Compatibility::Incompatible(Incompatibility::NoManifest)
    );
    assert_eq!(
        p.trial_refusal(TrialChoice::Try(SYS)),
        Some(TrialRefusal::Incompatible(SYS, Incompatibility::NoManifest))
    );
    // A boot that started on `sys` keeps serving it on a restart, unchecked.
    assert_eq!(p.system_to_serve_again(SYS), default(SystemRole::Retained));
}

#[test]
fn a_wrong_architecture_is_refused_in_the_list_the_try_and_the_arming() {
    let mut p = pool_with(Some(wrong_arch().encode().as_bytes()));
    refused_everywhere(&mut p, Incompatibility::Arch(other_arch()));
    // The same on a read-only open (the rescue menu's preview).
    let mut ro = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    assert_eq!(
        ro.trial_refusal(TrialChoice::Try(TRY)),
        Some(TrialRefusal::Incompatible(
            TRY,
            Incompatibility::Arch(other_arch())
        ))
    );
    assert_eq!(
        listed(&mut ro).compatibility,
        Compatibility::Incompatible(Incompatibility::Arch(other_arch()))
    );
}

#[test]
fn a_wrong_architecture_never_boots_or_becomes_the_default() {
    let why = Incompatibility::Arch(other_arch());
    let (mut p, started) = consumed_then(wrong_arch().encode().as_bytes());
    // The start: refused, and the default is what it serves instead.
    let incompatible = SystemError::Incompatible {
        role: SystemRole::Trial,
        uuid: TRY,
        why,
    };
    assert_eq!(p.system_to_serve(Some(&started)), Err(incompatible));
    let sys = p.volume(NAMED_SYSTEM).unwrap().unwrap();
    assert_eq!(
        p.system_to_serve(None),
        Ok(ServedSystem {
            role: SystemRole::Default,
            uuid: SYS,
            vol: sys
        })
    );
    // A restart is never asked for it: the start that refused it latched the
    // default (kurafsd). Asked anyway, a restart checks nothing (6L-3b ruling
    // 5, revised 2026-12-20): the latch is the first start's decision.
    assert_eq!(
        p.system_to_serve_again(TRY),
        Ok(ServedSystem {
            role: SystemRole::Trial,
            uuid: TRY,
            vol: try_vol(&mut p)
        })
    );
    // The trial stays consumed; it cannot be kept, only discarded.
    let before = record(&p);
    assert_eq!(before.trial, TrialState::Consumed(TRY));
    assert_eq!(
        listed(&mut p).compatibility,
        Compatibility::Incompatible(why)
    );
    let refusal = TrialRefusal::Incompatible(TRY, why);
    p.disk_mut().start_attempts();
    assert_eq!(p.trial_refusal(TrialChoice::Keep), Some(refusal));
    assert_eq!(
        p.choose_trial(TrialChoice::Keep, &before),
        Err(TrialError::Refused(refusal))
    );
    assert_eq!(p.promote_trial(), Err(Error::Invalid));
    assert_eq!(writes(p.disk_mut()), 0);
    assert_eq!(record(&p), before);
    assert_eq!(p.trial_refusal(TrialChoice::Discard), None);
    assert_eq!(p.choose_trial(TrialChoice::Discard, &before), Ok(TRY));
    assert_eq!(record(&p).default_system, Some(SYS));
    // Its message names what it was built for.
    let text = format!("{incompatible}");
    assert!(
        text.contains("trial system was not made for this system"),
        "{text}"
    );
    assert!(text.contains(other_arch().name()), "{text}");
}

#[test]
fn unreadable_feature_bits_and_another_format_are_refused() {
    let m = this_manifest();
    let cases = [
        (
            SystemManifest {
                incompat: m.incompat | 1 << 5,
                ..m
            },
            Incompatibility::UnknownFeatures {
                incompat: 1 << 5,
                ro_compat: 0,
            },
        ),
        (
            SystemManifest {
                incompat: m.incompat & !INSTALL_INCOMPAT,
                ..m
            },
            Incompatibility::MissingFeatures {
                incompat: INSTALL_INCOMPAT,
                ro_compat: 0,
            },
        ),
        (
            SystemManifest {
                format: FORMAT_VERSION + 1,
                ..m
            },
            Incompatibility::Format(FORMAT_VERSION + 1),
        ),
    ];
    for (manifest, why) in cases {
        let mut p = pool_with(Some(manifest.encode().as_bytes()));
        refused_everywhere(&mut p, why);
        let (mut p, started) = consumed_then(manifest.encode().as_bytes());
        assert_eq!(
            p.system_to_serve(Some(&started)),
            Err(SystemError::Incompatible {
                role: SystemRole::Trial,
                uuid: TRY,
                why
            })
        );
    }
    // The pool's own ro_compat bits: a system that does not read one the
    // pool carries now is refused, and accepted while the pool carries none.
    let no_snapshots = SystemManifest {
        ro_compat: m.ro_compat & !SNAPSHOT_RO,
        ..m
    };
    let mut p = pool_with(Some(no_snapshots.encode().as_bytes()));
    p.ro_compat &= !SNAPSHOT_RO;
    assert_eq!(p.trial_refusal(TrialChoice::Try(TRY)), None);
    p.ro_compat |= SNAPSHOT_RO;
    refused_everywhere(
        &mut p,
        Incompatibility::MissingFeatures {
            incompat: 0,
            ro_compat: SNAPSHOT_RO,
        },
    );
}

#[test]
fn missing_or_malformed_metadata_is_refused_never_assumed() {
    // No manifest at all: a system sealed before 6L-3b.
    let mut p = pool_with(None);
    refused_everywhere(&mut p, Incompatibility::NoManifest);
    // An empty file is malformed, at the start too.
    let (mut p, started) = consumed_then(b"");
    assert_eq!(
        p.system_to_serve(Some(&started)),
        Err(SystemError::Incompatible {
            role: SystemRole::Trial,
            uuid: TRY,
            why: Incompatibility::Malformed
        })
    );
    // `etc` a file, `etc/system` missing, or a directory, or too long, or
    // another version.
    type Shape = fn(&mut P, VolId);
    let shapes: [(Shape, Incompatibility); 5] = [
        (
            |p, v| {
                p.create(v, ROOT_OBJ, b"etc", ObjKind::File, ROOT, 1)
                    .unwrap();
            },
            Incompatibility::NoManifest,
        ),
        (
            |p, v| {
                p.create(v, ROOT_OBJ, b"etc", ObjKind::Dir, ROOT, 1)
                    .unwrap();
            },
            Incompatibility::NoManifest,
        ),
        (
            |p, v| {
                let etc = p
                    .create(v, ROOT_OBJ, b"etc", ObjKind::Dir, ROOT, 1)
                    .unwrap();
                let dir = p.create(v, etc, b"system", ObjKind::Dir, ROOT, 1).unwrap();
                p.create(v, dir, b"image", ObjKind::File, ROOT, 1).unwrap();
            },
            Incompatibility::Malformed,
        ),
        (
            |p, v| put_manifest(p, v, &[b'x'; MANIFEST_MAX + 1]),
            Incompatibility::Malformed,
        ),
        (
            |p, v| {
                let text = this_manifest().encode().replace("manifest 2", "manifest 3");
                put_manifest(p, v, text.as_bytes());
            },
            Incompatibility::Malformed,
        ),
    ];
    for (shape, why) in shapes {
        let mut p = pool_with(None);
        let vol = try_vol(&mut p);
        shape(&mut p, vol);
        p.commit(2 * S).unwrap();
        refused_everywhere(&mut p, why);
    }
    // Each says what it means.
    let none = format!("{}", Incompatibility::NoManifest);
    assert!(
        none.contains("etc/system") && none.contains("6L-3b"),
        "{none}"
    );
    let refusal = format!(
        "{}",
        TrialRefusal::Incompatible(TRY, Incompatibility::Malformed)
    );
    assert!(refusal.contains("cannot be tried or kept"), "{refusal}");
}

#[test]
fn an_unreadable_manifest_is_refused() {
    let mut p = pool_with(Some(this_manifest().encode().as_bytes()));
    let vol = try_vol(&mut p);
    // Every copy of the system volume's root node turns bad.
    let root = p.vol(vol).unwrap().disk_root.unwrap();
    let at: Vec<u64> = p
        .store
        .chunks()
        .locate(root.addr, root.blocks)
        .unwrap()
        .into_iter()
        .flatten()
        .collect();
    assert!(!at.is_empty());
    let mut d = p.into_disk();
    for block in at {
        d.corrupt(block * BLOCK as u64 + 9, &[1]);
    }
    let mut ro = Pool::open(d, Mode::ReadOnly).unwrap();
    ro.cache = NodeCache::new();
    assert_eq!(ro.compatibility(vol), Err(Incompatibility::Unreadable));
    assert_eq!(
        ro.trial_refusal(TrialChoice::Try(TRY)),
        Some(TrialRefusal::Incompatible(TRY, Incompatibility::Unreadable))
    );
}

/// 6L-3b ruling 7: `arm_trial` judges compatibility after the record's own
/// rules, so an incompatible system meets the answers that existed before:
/// unsaved changes `Busy`, no default `NotFound`, an armed trial `Busy`;
/// only then `Invalid`. The preview orders the same way. Each writes nothing.
#[test]
fn arming_judges_compatibility_after_the_record_s_rules() {
    let wrong = wrong_arch().encode();
    // Unsaved changes first.
    let mut p = pool_with(Some(wrong.as_bytes()));
    p.create_volume("home/new", [0x5E; 16], VolumeKind::File, ROOT, 2 * S)
        .unwrap();
    assert_eq!(p.arm_trial(TRY), Err(Error::Busy));
    assert_eq!(
        p.trial_refusal(TrialChoice::Try(TRY)),
        Some(TrialRefusal::Uncommitted)
    );
    p.commit(2 * S).unwrap();
    assert_eq!(p.arm_trial(TRY), Err(Error::Invalid));
    // An armed trial: `Busy`, not `Invalid`.
    let next: Guid = [0xC3; 16];
    let staged = p
        .create_volume(
            &staged_system_name(&next),
            next,
            VolumeKind::Sealed,
            ROOT,
            3 * S,
        )
        .unwrap();
    put_manifest(&mut p, staged, this_manifest().encode().as_bytes());
    p.commit(3 * S).unwrap();
    p.arm_trial(next).unwrap();
    let before = record(&p);
    p.disk_mut().start_attempts();
    assert_eq!(p.arm_trial(TRY), Err(Error::Busy));
    assert_eq!(
        p.trial_refusal(TrialChoice::Try(TRY)),
        Some(TrialRefusal::AlreadyArmed(next))
    );
    assert_eq!(writes(p.disk_mut()), 0);
    assert_eq!(record(&p), before);
    // No default: `NotFound`, not `Invalid`.
    let opts = FormatOptions {
        pool_uuid: [0x11; 16],
        device_uuid: [0x22; 16],
        install_uuid: [0x49; 16],
        now_ns: 1,
    };
    let mut p = Pool::format(SimDisk::new(MIN_POOL_BYTES), &opts).unwrap();
    p.create_volume(NAMED_SYSTEM, SYS, VolumeKind::Sealed, ROOT, 1)
        .unwrap();
    let vol = p
        .create_volume(&staged_system_name(&TRY), TRY, VolumeKind::Sealed, ROOT, 1)
        .unwrap();
    put_manifest(&mut p, vol, wrong.as_bytes());
    assert_eq!(p.commit(S), Ok(1));
    assert_eq!(record(&p).default_system, None);
    p.disk_mut().start_attempts();
    assert_eq!(p.arm_trial(TRY), Err(Error::NotFound));
    assert_eq!(
        p.trial_refusal(TrialChoice::Try(TRY)),
        Some(TrialRefusal::NoDefault)
    );
    assert_eq!(writes(p.disk_mut()), 0);
}

/// A pool whose TRY holds a compatible manifest made after 400 other files
/// (in `x`), so the manifest file's own records (keyed by its object id, the
/// newest) lie in tree leaves apart from `etc`'s and its name's, and the
/// reads to fail so that those records (its stat and its read, after `etc`
/// and its name were looked up) do not read, on every copy, while the
/// lookups still do. Answers the disk (no read failing yet), TRY's volume
/// and the reads to fail, `(offset, length)`.
fn manifest_records_fail() -> (SimDisk, VolId, Vec<(u64, usize)>) {
    let mut p = pool_with(None);
    let vol = try_vol(&mut p);
    p.create(vol, ROOT_OBJ, MANIFEST_DIR, ObjKind::Dir, ROOT, 1)
        .unwrap();
    let x = p
        .create(vol, ROOT_OBJ, b"x", ObjKind::Dir, ROOT, 1)
        .unwrap();
    for i in 0..400u64 {
        let name = format!("n{i:03}");
        p.create(vol, x, name.as_bytes(), ObjKind::File, ROOT, 1)
            .unwrap();
        if i % 40 == 39 {
            p.commit((2 + i) * S).unwrap();
        }
    }
    put_manifest(&mut p, vol, this_manifest().encode().as_bytes());
    p.commit(500 * S).unwrap();
    p.lookup(vol, ROOT_OBJ, MANIFEST_DIR).unwrap().unwrap();
    let mut d = p.into_disk();
    let clean = SimDisk::from_image(d.image().to_vec());
    let mut failed = Vec::new();
    let reads = |d: &mut SimDisk| -> Vec<(u64, usize)> {
        d.take_attempts()
            .into_iter()
            .filter_map(|a| match a {
                Attempt::Read(at, len) => Some((at, len)),
                _ => None,
            })
            .collect()
    };
    // What the lookups read, from a cold cache.
    let mut q = Pool::open(&mut d, Mode::ReadOnly).unwrap();
    q.cache = NodeCache::new();
    q.disk_mut().start_attempts();
    let etc = q.lookup(vol, ROOT_OBJ, MANIFEST_DIR).unwrap().unwrap();
    let file = q.lookup(vol, etc, MANIFEST_FILE).unwrap().unwrap();
    let lookups = reads(q.disk_mut());
    drop(q);
    // Fail what the file's own records add, then any copy read in its place.
    for _ in 0..4 {
        let mut q = Pool::open(&mut d, Mode::ReadOnly).unwrap();
        q.cache = NodeCache::new();
        assert_eq!(q.lookup(vol, ROOT_OBJ, MANIFEST_DIR), Ok(Some(etc)));
        assert_eq!(q.lookup(vol, etc, MANIFEST_FILE), Ok(Some(file)));
        q.disk_mut().start_attempts();
        let stat = q.stat(vol, file);
        let read = stat
            .as_ref()
            .ok()
            .map(|_| q.read(vol, file, 0, &mut [0; MANIFEST_MAX]));
        let own: Vec<(u64, usize)> = reads(q.disk_mut())
            .into_iter()
            .filter(|r| !lookups.contains(r))
            .collect();
        drop(q);
        if stat.is_err() || read.is_some_and(|r| r.is_err()) {
            return (clean, vol, failed);
        }
        assert!(
            !own.is_empty(),
            "the manifest's records share a node with the lookups"
        );
        for (at, len) in own {
            d.fail_reads(at, len as u64);
            failed.push((at, len));
        }
    }
    panic!("the manifest's records still read");
}

/// A read error on the manifest file itself (its own records, after `etc`
/// and its name were found), not on the volume root: `Unreadable`, on a
/// read-only and on a writable open, refused by the list, the preview, the
/// choice and the arming, worded as damage, and nothing written.
#[test]
fn a_read_error_on_the_manifest_itself_is_unreadable_read_only_or_writable() {
    for mode in [Mode::ReadOnly, Mode::ReadWrite] {
        let (d, vol, fail) = manifest_records_fail();
        // A writable open reads more than a read-only one: the records fail after it.
        let mut p = Pool::open(d, mode).unwrap();
        for &(at, len) in &fail {
            p.disk_mut().fail_reads(at, len as u64);
        }
        p.cache = NodeCache::new();
        // `etc` and its name still read: the error is the file's own.
        let etc = p.lookup(vol, ROOT_OBJ, MANIFEST_DIR).unwrap().unwrap();
        assert!(p.lookup(vol, etc, MANIFEST_FILE).unwrap().is_some());
        p.cache = NodeCache::new();
        assert_eq!(p.compatibility(vol), Err(Incompatibility::Unreadable));
        p.cache = NodeCache::new();
        let why = Incompatibility::Unreadable;
        let entry = listed(&mut p);
        assert_eq!(entry.compatibility, Compatibility::Incompatible(why));
        let before = record(&p);
        let refusal = TrialRefusal::Incompatible(TRY, why);
        p.disk_mut().start_attempts();
        p.cache = NodeCache::new();
        assert_eq!(p.trial_refusal(TrialChoice::Try(TRY)), Some(refusal));
        p.cache = NodeCache::new();
        let chosen = p.choose_trial(TrialChoice::Try(TRY), &before);
        p.cache = NodeCache::new();
        let armed = p.arm_trial(TRY);
        if mode == Mode::ReadWrite {
            assert_eq!(chosen, Err(TrialError::Refused(refusal)));
            assert_eq!(armed, Err(Error::Invalid));
        } else {
            assert_eq!(chosen, Err(TrialError::Pool(Error::ReadOnly)));
            assert_eq!(armed, Err(Error::ReadOnly));
        }
        assert_eq!(writes(p.disk_mut()), 0);
        assert_eq!(record(&p), before);
        // Worded as damage, not as a system made for another.
        let text = format!("{refusal}");
        assert!(text.contains("cannot be read, a sign of damage"), "{text}");
        assert!(!text.contains("not made for this system"), "{text}");
        let start = format!(
            "{}",
            SystemError::Incompatible {
                role: SystemRole::Trial,
                uuid: TRY,
                why
            }
        );
        assert!(
            start.contains("cannot be read, a sign of damage"),
            "{start}"
        );
        assert!(!start.contains("not made for this system"), "{start}");
    }
}

/// 6L-3b ruling 5, revised 2026-12-20 to follow the owner-accepted 6L-2b
/// ruling 10: a restart within the boot serves the latched trial without
/// checking it again, even once the pool carries a ro_compat bit (set by the
/// running engine: a snapshot, a scrub) that the trial's manifest lacks;
/// the start's own check, and so a later boot's fallback, are unchanged;
/// and a latched trial whose volume became unusable still serves nothing.
#[test]
fn a_restart_serves_its_latched_trial_without_a_second_check() {
    let m = this_manifest();
    let no_snapshots = SystemManifest {
        ro_compat: m.ro_compat & !SNAPSHOT_RO,
        ..m
    };
    let mut p = pool_with(Some(no_snapshots.encode().as_bytes()));
    p.ro_compat &= !SNAPSHOT_RO;
    p.arm_trial(TRY).unwrap();
    let started = p.consume_trial().unwrap().unwrap();
    let vol = try_vol(&mut p);
    let trial = Ok(ServedSystem {
        role: SystemRole::Trial,
        uuid: TRY,
        vol,
    });
    assert_eq!(p.system_to_serve(Some(&started)), trial);
    // The running engine sets a ro_compat bit during the boot.
    p.ro_compat |= SNAPSHOT_RO;
    let missing = Incompatibility::MissingFeatures {
        incompat: 0,
        ro_compat: SNAPSHOT_RO,
    };
    assert_eq!(p.compatibility(vol), Err(missing));
    // The start's check still refuses it, as a later boot's start would.
    assert_eq!(
        p.system_to_serve(Some(&started)),
        Err(SystemError::Incompatible {
            role: SystemRole::Trial,
            uuid: TRY,
            why: missing
        })
    );
    // A restart serves the boot's trial.
    assert_eq!(p.system_to_serve_again(TRY), trial);
    // Unusable mid-boot (here detached): nothing, no fallback.
    p.vols.live.get_mut(&vol.0).unwrap().room.flags = 1;
    assert_eq!(
        p.system_to_serve_again(TRY),
        Err(SystemError::Unusable {
            role: SystemRole::Trial,
            uuid: TRY
        })
    );
}

// Stage 7D, D31. Stored data and the candidate manifest independently
// constrain a trial, and each mutation must recheck the actual root.
fn provisioned() -> P {
    let mut p = pool_with(Some(this_manifest().encode().as_bytes()));
    put_accounts(&mut p);
    p.commit(2 * S).unwrap();
    p.mark_provisioned().unwrap();
    p
}

fn private_file(
    p: &mut P,
    vol: VolId,
    dir: crate::ObjId,
    name: &[u8],
    data: &[u8],
    uid: u32,
) -> crate::ObjId {
    let owner = Owner {
        uid,
        gid: uid,
        mode: 0o600,
    };
    let id = p.create(vol, dir, name, ObjKind::File, owner, 1).unwrap();
    p.write(vol, id, 0, data, 1).unwrap();
    id
}

#[test]
fn unknown_data_versions_are_not_trials_and_an_old_default_can_still_boot() {
    for version in [0, 2, u32::MAX] {
        let manifest = SystemManifest {
            data: version,
            ..this_manifest()
        }
        .encode();
        let mut p = pool_with(Some(manifest.as_bytes()));
        refused_everywhere(&mut p, Incompatibility::DataVersion(version));
        let (mut armed, started) = consumed_then(manifest.as_bytes());
        assert!(
            matches!(armed.system_to_serve(Some(&started)), Err(SystemError::Incompatible { why: Incompatibility::DataVersion(v), .. }) if v == version)
        );
        assert_eq!(armed.promote_trial(), Err(Error::Invalid));
        assert_eq!(armed.discard_trial(), Ok(TRY));
        assert_eq!(armed.system_to_serve(None).unwrap().uuid, SYS);
    }
    let old = this_manifest()
        .encode()
        .replace("manifest 2", "manifest 1")
        .replace("data 00000001\n", "");
    let mut p = pool_with(Some(old.as_bytes()));
    refused_everywhere(&mut p, Incompatibility::Malformed);
}

#[test]
fn service_data_is_checked_before_arming_or_changing_a_selector() {
    for malformed in [
        b"new.ready".as_slice(),
        b"passwd.new",
        b"future",
        b"last-login",
    ] {
        let mut p = provisioned();
        let v = p.volume("service/accountd").unwrap().unwrap();
        private_file(&mut p, v, ROOT_OBJ, malformed, b"unknown", 0);
        p.commit(3 * S).unwrap();
        refused_everywhere(&mut p, Incompatibility::Data);
        assert!(p.data_identity().is_err());
    }
    for field in sumi_accounts::files::RECORD_FILES {
        let mut p = provisioned();
        let v = p.volume("service/accountd").unwrap().unwrap();
        p.unlink(v, ROOT_OBJ, field.as_bytes(), 1).unwrap();
        private_file(&mut p, v, ROOT_OBJ, field.as_bytes(), b"invalid", 0);
        p.commit(3 * S).unwrap();
        refused_everywhere(&mut p, Incompatibility::Data);
        assert!(p.data_identity().is_err());
    }
    for consume in [false, true] {
        let mut p = provisioned();
        p.arm_trial(TRY).unwrap();
        let started = consume.then(|| p.consume_trial().unwrap().unwrap());
        let before = record(&p);
        p.create_volume(
            "service/later",
            [0x61; 16],
            VolumeKind::Service,
            Owner {
                mode: 0o700,
                ..ROOT
            },
            1,
        )
        .unwrap();
        p.commit(3 * S).unwrap();
        p.disk_mut().start_attempts();
        if let Some(started) = started {
            assert!(matches!(
                p.system_to_serve(Some(&started)),
                Err(SystemError::Incompatible {
                    why: Incompatibility::Data,
                    ..
                })
            ));
            assert_eq!(p.promote_trial(), Err(Error::Invalid));
            assert_eq!(
                p.trial_refusal(TrialChoice::Keep),
                Some(TrialRefusal::Incompatible(TRY, Incompatibility::Data))
            );
        } else {
            assert_eq!(p.consume_trial(), Err(Error::Invalid));
        }
        assert_eq!(
            p.trial_refusal(TrialChoice::Discard),
            Some(TrialRefusal::Incompatible(TRY, Incompatibility::Data))
        );
        assert_eq!(p.discard_trial(), Err(Error::Invalid));
        assert_eq!(record(&p), before);
        assert_eq!(writes(p.disk_mut()), 0);
    }
}

#[test]
fn rewind_requires_the_original_bytes_and_homes_even_when_trial_data_is_valid() {
    let mut p = provisioned();
    let before = p.data_identity().unwrap();
    let v = p.volume("service/accountd").unwrap().unwrap();
    // Independently valid service state may roll back. It does not become
    // part of the credential comparison.
    private_file(&mut p, v, ROOT_OBJ, b"last-login", b"SLH1\x00", 0);
    p.commit(3 * S).unwrap();
    assert!(p.data_identity().unwrap() == before);
    for field in sumi_accounts::files::RECORD_FILES {
        let unchanged = p.data_identity().unwrap();
        let file = p.lookup(v, ROOT_OBJ, field.as_bytes()).unwrap().unwrap();
        let n = p.stat(v, file).unwrap().size;
        p.write(v, file, n, b"# spelling\n", 1).unwrap();
        assert!(p.data_identity().unwrap() != unchanged);
    }
    let alice = p.volume("home/alice").unwrap().unwrap();
    for (uid, gid) in [(0, 1000), (1000, 0)] {
        p.set_owner(alice, ROOT_OBJ, uid, gid, 1).unwrap();
        assert!(p.data_identity().is_err());
    }
    p.set_owner(alice, ROOT_OBJ, 1000, 1000, 1).unwrap();
    let unchanged = p.data_identity().unwrap();
    p.remove_volume(alice).unwrap();
    assert!(p.data_identity().is_err());
    // Home creation is normally a first-start operation.
    p.commit(4 * S).unwrap();
    assert_eq!(p.trial_refusal(TrialChoice::Try(TRY)), None);
    p.create_volume(
        "home/alice",
        [0x93; 16],
        VolumeKind::File,
        Owner {
            uid: 1000,
            gid: 1000,
            mode: 0o700,
        },
        1,
    )
    .unwrap();
    assert!(p.data_identity().unwrap() != unchanged);
}

#[test]
fn a_provisioned_pool_cannot_claim_no_accounts() {
    let mut p = pool_with(Some(this_manifest().encode().as_bytes()));
    assert_eq!(p.trial_data(), Ok(()));
    assert!(p.data_identity().is_err());
    p.mark_provisioned().unwrap();
    refused_everywhere(&mut p, Incompatibility::Data);
    assert!(p.data_identity().is_err());
}

#[test]
fn private_account_files_require_service_ownership() {
    let mut p = provisioned();
    let v = p.volume("service/accountd").unwrap().unwrap();
    let file = p.lookup(v, ROOT_OBJ, b"passwd").unwrap().unwrap();
    assert!(p.data_identity().is_ok());

    for (uid, gid) in [(0, 1000), (1000, 0)] {
        p.set_owner(v, file, uid, gid, 3 * S).unwrap();
        p.commit(3 * S).unwrap();
        refused_everywhere(&mut p, Incompatibility::Data);
        assert!(p.data_identity().is_err());
    }
}

#[test]
fn private_desktop_files_require_the_storage_ownership() {
    for (scoped, account_uid, owner_uid, accepts_other_group) in [
        (false, 1000u32, 0, false),
        (true, 0, 0, false),
        (true, 1000, 1000, true),
    ] {
        let mut p = provisioned();
        let storage = Owner {
            mode: 0o700,
            ..ROOT
        };
        let name = if scoped {
            "desktop/state"
        } else {
            "service/appd"
        };
        let vol = p
            .create_volume(name, [0x71; 16], VolumeKind::Service, storage, 1)
            .unwrap();
        let owner = Owner {
            uid: owner_uid,
            ..storage
        };
        let root = if scoped {
            p.create(
                vol,
                ROOT_OBJ,
                format!("user-{account_uid}").as_bytes(),
                ObjKind::Dir,
                owner,
                1,
            )
            .unwrap()
        } else {
            ROOT_OBJ
        };
        let user = p
            .create(
                vol,
                root,
                format!("{account_uid}").as_bytes(),
                ObjKind::Dir,
                owner,
                1,
            )
            .unwrap();
        let mut record = b"SAH1".to_vec();
        record.extend(account_uid.to_le_bytes());
        record.extend(blake3::hash(&record).as_bytes());
        let file = private_file(&mut p, vol, user, b"handlers", &record, owner_uid);
        p.commit(3 * S).unwrap();
        assert!(p.data_identity().is_ok());
        assert_eq!(p.trial_refusal(TrialChoice::Try(TRY)), None);

        p.set_owner(vol, file, owner_uid, 42, 4 * S).unwrap();
        p.commit(4 * S).unwrap();
        if accepts_other_group {
            assert!(p.data_identity().is_ok());
            assert_eq!(p.trial_refusal(TrialChoice::Try(TRY)), None);
        } else {
            refused_everywhere(&mut p, Incompatibility::Data);
            assert!(p.data_identity().is_err());
        }

        p.set_owner(vol, file, 42, 0, 5 * S).unwrap();
        p.commit(5 * S).unwrap();
        refused_everywhere(&mut p, Incompatibility::Data);
        assert!(p.data_identity().is_err());
    }
}

#[test]
fn desktop_storage_checks_the_envelopes_and_does_not_read_app_files() {
    for scoped in [true, false] {
        let mut p = provisioned();
        let before = p.data_identity().unwrap();
        let storage = Owner {
            mode: 0o700,
            ..ROOT
        };
        let name = if scoped {
            "desktop/state"
        } else {
            "service/appd"
        };
        let vol = p
            .create_volume(name, [0x71; 16], VolumeKind::Service, storage, 1)
            .unwrap();
        let owner = Owner {
            uid: if scoped { 1000 } else { 0 },
            ..storage
        };
        let root = if scoped {
            p.create(vol, ROOT_OBJ, b"user-1000", ObjKind::Dir, owner, 1)
                .unwrap()
        } else {
            ROOT_OBJ
        };
        let user = p
            .create(vol, root, b"1000", ObjKind::Dir, owner, 1)
            .unwrap();
        let opaque = format!("state-{}", "3b".repeat(32));
        let dir = p
            .create(vol, user, opaque.as_bytes(), ObjKind::Dir, owner, 1)
            .unwrap();
        private_file(&mut p, vol, dir, b"future", b"opaque", owner.uid);
        let mut handler = None;
        let mut policy = alloc::vec![0;44];
        policy[0] = 1; // appd registry namespaces are never all zero.
        for (tag, name, payload) in [
            (b"SAH1".as_slice(), "handlers", Vec::new()),
            (b"SAC1", "choices", alloc::vec![0;4]),
            (b"SABPOL\0\x01", "policy", policy),
            (b"SUMIRE\0\x01", "reopen", alloc::vec![0;12]),
        ] {
            let mut record = tag.to_vec();
            record.extend(1000u32.to_le_bytes());
            record.extend(payload);
            record.extend(blake3::hash(&record).as_bytes());
            let obj = private_file(&mut p, vol, user, name.as_bytes(), &record, owner.uid);
            if name == "handlers" {
                handler = Some(obj);
            }
        }
        p.commit(3 * S).unwrap();
        assert!(p.data_identity().unwrap() == before);
        assert_eq!(p.trial_refusal(TrialChoice::Try(TRY)), None);
        for (version, uid, valid_digest) in
            [(b'2', 1000u32, true), (b'1', 42, true), (b'1', 1000, false)]
        {
            let mut record = b"SAH".to_vec();
            record.push(version);
            record.extend(uid.to_le_bytes());
            record.extend(blake3::hash(&record).as_bytes());
            if !valid_digest {
                record[8] ^= 1;
            }
            p.write(vol, handler.unwrap(), 0, &record, 1).unwrap();
            p.commit(4 * S).unwrap();
            refused_everywhere(&mut p, Incompatibility::Data);
            assert!(p.data_identity().is_err());
        }
    }
}

#[test]
fn a_stale_public_copy_must_not_rebind_homes_or_damage_alerts() {
    let mut p = provisioned();
    let v = p.volume("service/accountd").unwrap().unwrap();
    let etc = p
        .create_volume("etc", [0x73; 16], VolumeKind::File, ROOT, 1)
        .unwrap();
    for name in [b"passwd".as_slice(), b"group"] {
        let obj = p.lookup(v, ROOT_OBJ, name).unwrap().unwrap();
        let mut buf = alloc::vec![0; p.stat(v,obj).unwrap().size as usize];
        p.read(v, obj, 0, &mut buf).unwrap();
        let file = p
            .create(
                etc,
                ROOT_OBJ,
                name,
                ObjKind::File,
                Owner {
                    mode: 0o644,
                    ..ROOT
                },
                1,
            )
            .unwrap();
        p.write(etc, file, 0, &buf, 1).unwrap();
        assert!(p.data_identity().is_ok());
        p.write(etc, file, 0, b"x", 1).unwrap();
        assert!(p.data_identity().is_err());
        p.write(etc, file, 0, &buf, 1).unwrap();
        assert!(p.data_identity().is_ok());
    }
}

#[test]
fn an_unsaved_store_cannot_authorize_selector_publication() {
    let mut p = provisioned();
    p.arm_trial(TRY).unwrap();
    let v = p.volume("service/accountd").unwrap().unwrap();
    let f = p.lookup(v, ROOT_OBJ, b"group").unwrap().unwrap();
    let n = p.stat(v, f).unwrap().size;
    p.write(v, f, n, b"# changed\n", 1).unwrap();
    assert_eq!(p.consume_trial(), Err(Error::Busy));
    p.commit(3 * S).unwrap();
    p.consume_trial().unwrap().unwrap();
    p.write(v, f, n, b"# pending\n", 1).unwrap();
    let before = record(&p);
    p.disk_mut().start_attempts();
    for choice in [TrialChoice::Keep, TrialChoice::Discard] {
        assert_eq!(p.trial_refusal(choice), Some(TrialRefusal::Uncommitted));
        assert_eq!(
            p.choose_trial(choice, &before),
            Err(TrialError::Refused(TrialRefusal::Uncommitted))
        );
    }
    assert_eq!(p.promote_trial(), Err(Error::Busy));
    assert_eq!(p.discard_trial(), Err(Error::Busy));
    assert_eq!(record(&p), before);
    assert_eq!(writes(p.disk_mut()), 0);
}

/// Seal each fixture independently. Even a checksum-valid service file
/// cannot authorize publication if appd would reject a row in it.
fn app_record_checked(tag: &[u8], name: &[u8], payload: &[u8], accepted: bool) {
    let mut p = provisioned();
    let owner = Owner {
        mode: 0o700,
        ..ROOT
    };
    let vol = p
        .create_volume("service/appd", [0x71; 16], VolumeKind::Service, owner, 1)
        .unwrap();
    let user = p
        .create(vol, ROOT_OBJ, b"1000", ObjKind::Dir, owner, 1)
        .unwrap();
    let mut record = tag.to_vec();
    record.extend(1000u32.to_le_bytes());
    record.extend(payload);
    record.extend(blake3::hash(&record).as_bytes());
    private_file(&mut p, vol, user, name, &record, 0);
    p.commit(3 * S).unwrap();
    if accepted {
        assert!(p.data_identity().is_ok());
        assert_eq!(p.trial_refusal(TrialChoice::Try(TRY)), None);
    } else {
        refused_everywhere(&mut p, Incompatibility::Data);
        assert!(p.data_identity().is_err());
    }
}

#[test]
fn desktop_policy_checks_grant_indices_tags_and_uniqueness() {
    fn policy(
        origin: u8,
        directory: &str,
        id: &str,
        installation: u8,
        grants: &[[u8; 4]],
    ) -> Vec<u8> {
        let mut b = [1u8; 32].to_vec();
        b.extend(1u64.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.push(origin);
        for text in [directory, id] {
            b.push(text.len() as u8);
            b.extend(text.as_bytes());
        }
        b.extend([installation; 32]);
        b.extend([3u8; 64]);
        b.extend((grants.len() as u16).to_le_bytes());
        b.extend(grants.as_flattened());
        b
    }
    let test = |payload: Vec<u8>, accepted| {
        app_record_checked(b"SABPOL\0\x01", b"policy", &payload, accepted)
    };
    let sample = |rows: &[[u8; 4]]| policy(1, "Edit.app", "org.edit", 2, rows);
    test(sample(&[[0, 0, 1, 0], [0, 0, 2, 1], [0, 0, 3, 1]]), true);
    for row in [
        [0, 0, 4, 0],
        [0, 0, 0, 0],
        [0, 0, 1, 2],
        [1, 0, 1, 1],
        [0, 1, 1, 1],
    ] {
        test(sample(&[row]), false);
    }
    test(sample(&[[0, 0, 2, 0], [0, 0, 2, 1]]), false);
    test(policy(1, "bad", "org.edit", 2, &[]), false);
    test(policy(1, "Edit.app", "bad", 2, &[]), false);
    test(policy(1, "Edit.app", "org.edit", 0, &[]), false);
}

#[test]
fn desktop_handlers_reject_duplicate_keys() {
    let mut handlers = [5u8; 128];
    handlers[64] = 4;
    app_record_checked(b"SAH1", b"handlers", &handlers, true);
    handlers[64] = 5;
    app_record_checked(b"SAH1", b"handlers", &handlers, false);
}

/// appd remembers which app opens a type in `choices` (user-std/appd/src/choices.rs).
#[test]
fn desktop_choices_are_checked_as_strictly_as_appd_reads_them() {
    for (what, good, payload) in examples() {
        std::println!("{what}: {payload:?}");
        app_record_checked(b"SAC1", b"choices", &payload, good);
    }
    // Another version, and a file appd was still writing.
    app_record_checked(b"SAC2", b"choices", &[0; 4], false);
    app_record_checked(b"SAC1", b"choices.new", &[0; 4], false);
}

/// Records of `choices` after its tag and user ID, and whether they are good.
/// The same list is in user-std/appd/src/choices/tests.rs.
/// Change both together: a record that only one side accepts either blocks a trial system
/// for a healthy account or lets a damaged one pass.
fn examples() -> Vec<(&'static str, bool, Vec<u8>)> {
    // One app for a type: its type, ID, origin and folder. Then one extension.
    let app = |b: &mut Vec<u8>, mime: &[u8], id: &[u8], origin: u8, folder: &[u8]| {
        for text in [mime, id] {
            b.push(text.len() as u8);
            b.extend(text);
        }
        b.push(origin);
        b.push(folder.len() as u8);
        b.extend(folder);
    };
    let one = |mime: &[u8], id: &[u8], origin, folder: &[u8]| {
        let mut b = [1, 0, 0, 0].to_vec();
        app(&mut b, mime, id, origin, folder);
        b
    };
    let folder = |name: &[u8]| one(b"text/plain", b"org.edit", 0, name);
    let many = |apps: u16, extensions: u16| {
        let mut b = apps.to_le_bytes().to_vec();
        b.extend(extensions.to_le_bytes());
        for n in 0..apps {
            app(&mut b, &n.to_be_bytes(), b"org.two", 0, b"Two.app");
        }
        for n in 0..extensions {
            b.push(2);
            b.extend([b'a' + (n >> 5) as u8, b'A' + (n & 31) as u8]);
            b.extend(b"\x0atext/plain");
        }
        b
    };
    let long = [&[b'x'; 251][..], b".app"].concat();
    let mut list = [
        ("empty", true, [0, 0, 0, 0].to_vec()),
        ("types and extensions", true, many(2, 2)),
        ("extensions only", true, many(0, 3)),
        ("as many rows as fit", true, many(100, 156)),
        ("one type too many", false, many(101, 156)),
        ("one extension too many", false, many(100, 157)),
        ("counts that overflow", false, [0xff; 4].to_vec()),
        (
            "a system app",
            true,
            one(b"text/plain", b"org.edit", 1, b"Edit.app"),
        ),
        (
            "an unknown origin",
            false,
            one(b"text/plain", b"org.edit", 2, b"Edit.app"),
        ),
        // appd compares these with real apps and types later, so any text is good.
        ("empty texts", true, one(b"", b"", 0, b"Edit.app")),
        (
            "a type with a line end",
            true,
            one(b"a\nb", b"no id", 0, b"Edit.app"),
        ),
        (
            "a type that is no text",
            false,
            one(b"\xff", b"org.edit", 0, b"Edit.app"),
        ),
        (
            "an ID that is no text",
            false,
            one(b"text/plain", b"\xc3", 0, b"Edit.app"),
        ),
        ("the longest folder", true, folder(&long)),
        (
            "a folder with other letters",
            true,
            folder("\u{c9}dit mine.app".as_bytes()),
        ),
        ("the same type twice", false, {
            let mut b = [2, 0, 0, 0].to_vec();
            app(&mut b, b"text/plain", b"org.edit", 0, b"Edit.app");
            app(&mut b, b"text/plain", b"org.two", 1, b"Two.app");
            b
        }),
        (
            "the same extension twice",
            false,
            b"\0\0\x02\0\x01a\x01b\x01a\x01c".to_vec(),
        ),
        ("the same text as type and extension", true, {
            let mut b = [1, 0, 1, 0].to_vec();
            app(&mut b, b"a", b"b", 0, b"Edit.app");
            b.extend(b"\x01a\x01b");
            b
        }),
        (
            "an extension that is no text",
            false,
            b"\0\0\x01\0\x01\xff\x01b".to_vec(),
        ),
        (
            "a meaning that is no text",
            false,
            b"\0\0\x01\0\x01a\x01\xff".to_vec(),
        ),
        ("a byte too many", false, [0, 0, 0, 0, 0].to_vec()),
        ("a row too many", false, {
            let mut b = many(1, 0);
            b.extend(b"\x01a\x01b");
            b
        }),
    ]
    .to_vec();
    for name in [
        &b"Edit"[..],
        b"",
        b".app",
        b" .app",
        b"..app",
        b".Edit.app",
        b"a/b.app",
        b"a\\b.app",
        b"a\nb.app",
        b"\xff.app",
        "a\u{202e}b.app".as_bytes(),
        "a\u{200e}b.app".as_bytes(),
        "a\u{2028}b.app".as_bytes(),
        "a\u{2066}b.app".as_bytes(),
        "a\u{61c}b.app".as_bytes(),
        "a\u{feff}b.app".as_bytes(),
    ] {
        list.push(("a bad folder", false, folder(name)));
    }
    let whole = many(2, 1);
    for n in 0..whole.len() {
        list.push(("cut short", false, whole[..n].to_vec()));
    }
    list
}

#[test]
fn desktop_reopen_refuses_unknown_placement_tags_and_attempts() {
    let mut body = alloc::vec![1, 1, 0, 0];
    body.extend(1u64.to_le_bytes());
    body.extend([7; 96]); // installation, code, manifest
    body.extend([0; 32]); // no document
    for value in [1u64, 0, 1] {
        body.extend(value.to_le_bytes()); // role, attempt, output
    }
    for value in [0u32, 0, 320, 240] {
        body.extend(value.to_le_bytes()); // x, y, width, height
    }
    let test = |tags: [u8; 5], accepted| {
        let mut b = body.clone();
        b.extend(tags);
        app_record_checked(b"SUMIRE\0\x01", b"reopen", &b, accepted);
    };
    test([1, 1, 1, 0, 0], true);
    for tags in [
        [0, 1, 1, 0, 0],
        [1, 9, 1, 0, 0],
        [1, 1, 5, 0, 0],
        [1, 1, 1, 2, 0],
        [1, 1, 1, 0, 1],
    ] {
        test(tags, false);
    }
}
