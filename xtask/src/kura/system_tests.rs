//! KuraFS 6L-2: a new sealed system staged next to the current one leaves the default, its
//! bytes and every other volume as they were; a failed staging commits nothing; and the host
//! never rewrites `sys` in place while it is not the system a normal start serves or a trial
//! is pending.
use super::tests::{
    Item, add_home_file, assert_sys_is, assert_volume_is, bytes, seed, sys_file, sys_list, temp,
    tree,
};
use super::*;
use crate::image::SysFile;
use sumi_kurafs::{InstallRecord, ServedSystem, SystemRole};

/// Every volume by name, each object with its metadata and bytes.
type Everything = BTreeMap<String, (VolumeKind, Vec<(String, Stat, Vec<u8>)>)>;

fn everything(p: &Path) -> Everything {
    let infos = open_pool(p, Mode::ReadOnly).unwrap().volumes().unwrap();
    infos
        .into_iter()
        .map(|v| {
            let items = tree(p, &v.name)
                .into_iter()
                .map(|(path, Item { st, data, .. })| (path, st, data))
                .collect();
            (v.name, (v.kind, items))
        })
        .collect()
}

fn record(p: &Path) -> InstallRecord {
    open_pool(p, Mode::ReadOnly)
        .unwrap()
        .install_record()
        .unwrap()
}

fn served(p: &Path) -> ServedSystem {
    open_pool(p, Mode::ReadOnly)
        .unwrap()
        .system_to_serve(None)
        .unwrap()
}

/// A made disk (`sys` the default) whose `sys` holds [`sys_list`], with a home.
fn made(name: &str) -> PathBuf {
    let p = temp(name);
    make_image(&p, KURA_DISK_BYTES, true, 1_000_000_000, &seed()).unwrap();
    sync_sys(&p, &sys_list(), 2_000_000_000).unwrap();
    add_home_file(&p, b"kept\n");
    p
}

/// [`sys_list`] changed: one file rewritten, one gone, one new, and a system manifest this
/// host's engine accepts as a trial (6L-3b: a build's own list has it from
/// `image::sys_files_for`; [`sys_list`] stands for a disk made before it).
fn next_list() -> Vec<SysFile> {
    let mut files: Vec<SysFile> = sys_list()
        .into_iter()
        .filter(|f| f.path != "share/empty")
        .collect();
    files
        .iter_mut()
        .find(|f| f.path == "etc/image")
        .unwrap()
        .data = b"sumi system image 2\n".to_vec();
    files.push(sys_file("share/new/file", 0o644, &bytes(7000, 9)));
    let manifest = sumi_kurafs::SystemManifest::for_arch(sumi_kurafs::SystemArch::this().unwrap());
    files.push(sys_file(
        sumi_kurafs::format::system::MANIFEST_PATH,
        0o644,
        manifest.encode().as_bytes(),
    ));
    files
}

#[test]
fn staging_leaves_the_default_its_bytes_and_every_volume_unchanged() {
    let p = made("stage");
    let before = everything(&p);
    let record_before = record(&p);
    let default = served(&p);
    assert_eq!(default.role, SystemRole::Default);
    assert_eq!(record_before.default_system, Some(default.uuid));
    let files = next_list();
    let staged = stage_system(&p, &files, 3_000_000_000).unwrap();
    assert_eq!(staged.name, staged_system_name(&staged.uuid));
    assert_eq!(
        (
            staged.report.written,
            staged.report.removed,
            staged.report.kept
        ),
        (files.len(), 0, 0)
    );
    // The record, the system a start serves, and every volume but the new one.
    assert_eq!(record(&p), record_before);
    assert_eq!(served(&p), default);
    let mut after = everything(&p);
    let (kind, _) = after.remove(&staged.name).unwrap();
    assert_eq!(kind, VolumeKind::Sealed);
    assert!(after == before);
    assert_sys_is(&p, &sys_list());
    // The new system holds the list, a file with two names as two files.
    assert_volume_is(&p, &staged.name, &files);
    let st = {
        let mut pool = open_pool(&p, Mode::ReadOnly).unwrap();
        let vol = pool.volume(&staged.name).unwrap().unwrap();
        pool.stat(vol, ROOT_OBJ).unwrap()
    };
    assert_eq!((st.uid, st.gid, st.mode), (0, 0, 0o755));
    let new = tree(&p, &staged.name);
    assert_ne!(new["lib/libc.so"].obj, new["lib/ld-musl-x86_64.so.1"].obj);
    // A second staging makes another system; the engine accepts either as a trial.
    let again = stage_system(&p, &files, 4_000_000_000).unwrap();
    assert_ne!(again.uuid, staged.uuid);
    let mut pool = open_pool(&p, Mode::ReadWrite).unwrap();
    pool.arm_trial(staged.uuid).unwrap();
    drop(pool);
    assert!(check_image(&p).unwrap().is_clean());
    std::fs::remove_file(&p).unwrap();
}

/// KuraFS 6L-3b: a system staged from a build's own `/sys` list carries the build's system
/// manifest, so the engine offers, arms and boots it as a trial where the engine runs on the
/// build's architecture (this host's, here) and refuses the other architecture's by name.
/// The `sys` of a made disk (from [`sys_list`], no manifest), listed once it is no longer the
/// default, is refused as having none.
#[test]
fn a_staged_build_carries_its_manifest_and_passes_the_engine_s_check() {
    use crate::guest::Guest;
    use sumi_kurafs::{Compatibility, Incompatibility, SystemArch, TrialChoice};
    let p = made("manifest");
    let host = match SystemArch::this().unwrap() {
        SystemArch::X86_64 => Guest::X86,
        SystemArch::Aarch64 => Guest::Arm,
    };
    let other = match host {
        Guest::X86 => Guest::Arm,
        Guest::Arm => Guest::X86,
    };
    let built = |guest| crate::image::sys_files_for(&[], &[], None, guest).unwrap();
    let ours = stage_system(&p, &built(host), 3_000_000_000).unwrap();
    let theirs = stage_system(&p, &built(other), 4_000_000_000).unwrap();
    assert_volume_is(&p, &ours.name, &built(host));
    let mut pool = open_pool(&p, Mode::ReadWrite).unwrap();
    let wrong = match other {
        Guest::X86 => SystemArch::X86_64,
        Guest::Arm => SystemArch::Aarch64,
    };
    let listed = |pool: &mut KuraPool, uuid| {
        pool.systems()
            .unwrap()
            .into_iter()
            .find(|e| e.uuid == uuid)
            .unwrap()
            .compatibility
    };
    assert_eq!(listed(&mut pool, ours.uuid), Compatibility::Compatible);
    assert_eq!(
        listed(&mut pool, theirs.uuid),
        Compatibility::Incompatible(Incompatibility::Arch(wrong))
    );
    assert!(pool.trial_refusal(TrialChoice::Try(theirs.uuid)).is_some());
    assert_eq!(pool.trial_refusal(TrialChoice::Try(ours.uuid)), None);
    pool.arm_trial(ours.uuid).unwrap();
    let started = pool.consume_trial().unwrap().unwrap();
    assert_eq!(
        pool.system_to_serve(Some(&started)).unwrap().uuid,
        ours.uuid
    );
    // Kept, ours is the default; the made `sys`, a retained system now, is listed as
    // carrying no manifest (the engine's check is crate-internal since 6M-1c's clean-up:
    // the list is how the host asks it).
    assert_eq!(pool.promote_trial(), Ok(ours.uuid));
    let sys = pool.systems().unwrap();
    let sys = sys
        .iter()
        .find(|e| e.volume.as_ref().is_some_and(|(_, n)| n == "sys"));
    assert_eq!(
        sys.unwrap().compatibility,
        Compatibility::Incompatible(Incompatibility::NoManifest)
    );
    drop(pool);
    assert!(check_image(&p).unwrap().is_clean());
    std::fs::remove_file(&p).unwrap();
}

#[test]
fn a_failed_staging_commits_nothing() {
    let p = temp("stage-full");
    make_image(&p, 40 << 20, true, 1_000_000_000, &seed()).unwrap();
    let usable = {
        let pool = open_pool(&p, Mode::ReadOnly).unwrap();
        let u = pool.usage();
        (u.free_blocks - u.margin_blocks) * 4096
    };
    let commit = open_pool(&p, Mode::ReadOnly).unwrap().last_commit();
    let before = everything(&p);
    let record_before = record(&p);
    // More than the free space, with no commit to let anything go.
    let each = (usable / 3) as usize;
    let big: Vec<SysFile> = (0..4u8)
        .map(|i| sys_file(&format!("share/big{i}"), 0o644, &bytes(each, i)))
        .collect();
    let mut twice = sys_list();
    twice.push(sys_file("etc/image", 0o644, b"again\n"));
    for files in [big, twice] {
        assert!(stage_system(&p, &files, 3_000_000_000).is_err());
        assert_eq!(open_pool(&p, Mode::ReadOnly).unwrap().last_commit(), commit);
        assert!(everything(&p) == before);
        assert_eq!(record(&p), record_before);
    }
    assert!(check_image(&p).unwrap().is_clean());
    std::fs::remove_file(&p).unwrap();
}

#[test]
fn the_host_never_rewrites_sys_while_it_is_not_the_served_system() {
    let p = made("selected");
    let staged = stage_system(&p, &next_list(), 3_000_000_000).unwrap();
    // `sys` the default, nothing pending: a refresh goes ahead.
    let mut refreshed = sys_list();
    refreshed[0].data = b"sumi system image 1b\n".to_vec();
    assert!(matches!(
        refresh_sys(&p, &refreshed, 4_000_000_000),
        Refresh::Refreshed(_)
    ));
    let listed = sys_list();
    let unchanged = |p: &Path, what: &str| {
        let sys = tree(p, "sys");
        assert!(sys["etc/image"].data == b"sumi system image 1b\n", "{what}");
    };
    let refused = |p: &Path, what: &str| {
        let bytes_before = std::fs::read(p).unwrap();
        let commit = open_pool(p, Mode::ReadOnly).unwrap().last_commit();
        match refresh_sys(p, &listed, 5_000_000_000) {
            Refresh::Unsafe(why) => assert!(why.contains(&staged.name), "{what}: {why}"),
            other => panic!("{what}: {other:?}"),
        }
        assert!(std::fs::read(p).unwrap() == bytes_before, "{what}");
        let err = sync_sys(p, &listed, 5_000_000_000).unwrap_err();
        assert!(err.contains(&staged.name), "{what}: {err}");
        assert_eq!(
            open_pool(p, Mode::ReadOnly).unwrap().last_commit(),
            commit,
            "{what}"
        );
        unchanged(p, what);
    };
    let change = |p: &Path, f: &dyn Fn(&mut KuraPool)| {
        let mut pool = open_pool(p, Mode::ReadWrite).unwrap();
        f(&mut pool);
    };
    change(&p, &|pool| pool.arm_trial(staged.uuid).unwrap());
    refused(&p, "armed");
    change(&p, &|pool| {
        let started = pool.consume_trial().unwrap().unwrap();
        assert_eq!(started.uuid(), staged.uuid);
    });
    refused(&p, "consumed");
    change(&p, &|pool| {
        assert_eq!(pool.promote_trial(), Ok(staged.uuid))
    });
    assert_eq!(served(&p).uuid, staged.uuid);
    refused(&p, "another default");
    // Staging stays allowed: it writes neither selected system.
    let third = stage_system(&p, &sys_list(), 6_000_000_000).unwrap();
    assert_volume_is(&p, &third.name, &sys_list());
    std::fs::remove_file(&p).unwrap();
}

/// The next interactive launch must hand the guest both sealed systems
/// untouched. Losing either one before the operator decides would make a
/// failed trial or a return to the previous default unsafe.
#[test]
fn an_ordinary_launch_preserves_both_systems_until_the_trial_is_decided() {
    use crate::guest::Guest;
    let root = tempfile::tempdir().unwrap();
    let disk = run_disk_path(root.path());
    make_image(&disk, 64 << 20, true, 1, &seed()).unwrap();
    sync_sys(&disk, &sys_list(), 2).unwrap();
    let staged = stage_system(&disk, &next_list(), 3).unwrap();
    let mut refresh = sys_list();
    refresh[0].data = b"another build".to_vec();
    for consumed in [false, true] {
        let mut pool = open_pool(&disk, Mode::ReadWrite).unwrap();
        if consumed {
            assert_eq!(pool.consume_trial().unwrap().unwrap().uuid(), staged.uuid);
        } else {
            pool.arm_trial(staged.uuid).unwrap();
        }
        drop(pool);
        let before = std::fs::read(&disk).unwrap();
        for guest in [Guest::X86, Guest::Arm] {
            let (_lock, selected) = RunMode::Ordinary
                .attach(guest, &disk, Some(&refresh))
                .unwrap();
            assert_eq!(selected, Some(disk.as_path()));
            assert!(
                std::fs::read(&disk).unwrap() == before,
                "{guest:?} trial consumed={consumed}"
            );
        }
    }
}

/// The normal fixture has real synthetic password records before the
/// first start has made the homes. Exercise the same writer and decoder
/// as the two guest images without booting or reading local credentials.
#[test]
fn a_trial_understands_seeded_accounts_before_homes_are_made() {
    let path = temp("stage-accounts");
    let seed = super::tests::test_seed();
    make_image(&path, KURA_DISK_BYTES, true, 1_000_000_000, &seed).unwrap();
    sync_sys(&path, &sys_list(), 2_000_000_000).unwrap();
    let staged = stage_system(&path, &next_list(), 3_000_000_000).unwrap();
    let mut pool = open_pool(&path, Mode::ReadWrite).unwrap();
    assert!(
        pool.volumes()
            .unwrap()
            .iter()
            .all(|v| !v.name.starts_with("home/"))
    );
    pool.arm_trial(staged.uuid).unwrap();
    let started = pool.consume_trial().unwrap().unwrap();
    assert_eq!(
        pool.system_to_serve(Some(&started)).unwrap().uuid,
        staged.uuid
    );
    assert_eq!(pool.promote_trial(), Ok(staged.uuid));
    drop(pool);
    assert_eq!(served(&path).uuid, staged.uuid);
    assert!(check_image(&path).unwrap().is_clean());
    std::fs::remove_file(path).unwrap();
}
