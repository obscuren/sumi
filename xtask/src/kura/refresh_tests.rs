//! 6J-1 (owner ruling Q1): an interactive launch refreshes the sealed `sys` of an existing,
//! safe run disk, writes nothing else, and leaves every unsafe or missing disk untouched.
use super::attach_tests::{damage, snapshot};
use super::tests::{
    Item, add_home_file, assert_sys_is, no_default_image, seed, stage3_image, stage3_image_with,
    strip_install_bit, sys_list, tree,
};
use super::*;

fn dir(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("xtask-refresh-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    root
}

/// The same pending refresh must be observable after recovery on either
/// architecture. The final ordinary boot proves the fixture needs a write.
#[test]
fn explicit_recovery_skips_a_real_pending_refresh() {
    use crate::guest::Guest;
    let root = tempfile::tempdir().unwrap();
    let disk = run_disk_path(root.path());
    let files = sys_list();
    for guest in [Guest::X86, Guest::Arm] {
        let (lock, selected) = RunMode::Recovery
            .attach(guest, &disk, Some(&files))
            .unwrap();
        assert!(selected.is_none());
        assert!(!disk.exists());
        drop(lock);
        make_image(&disk, 40 << 20, true, 1, &seed()).unwrap();
        let before = fs::read(&disk).unwrap();
        for mode in [RunMode::Recovery, RunMode::InstallMedia] {
            let (_lock, selected) = mode.attach(guest, &disk, Some(&files)).unwrap();
            assert_eq!(selected, Some(disk.as_path()));
            assert!(
                fs::read(&disk).unwrap() == before,
                "{guest:?} changed the disk"
            );
        }
        let (_lock, _) = RunMode::Ordinary
            .attach(guest, &disk, Some(&files))
            .unwrap();
        assert!(fs::read(&disk).unwrap() != before);
        assert_sys_is(&disk, &files);
        fs::remove_file(&disk).unwrap();
    }
}

/// Installation media can only be requested on the explicit recovery path.
#[test]
fn the_media_switch_cannot_enable_host_refresh() {
    assert!(RunMode::from_flags(false, true).is_err());
    assert_eq!(RunMode::from_flags(false, false), Ok(RunMode::Ordinary));
    assert_eq!(RunMode::from_flags(true, false), Ok(RunMode::Recovery));
    assert_eq!(RunMode::from_flags(true, true), Ok(RunMode::InstallMedia));
}

/// Every volume but `sys`: its name, kind and each object with its bytes and metadata.
type Volume = (
    String,
    VolumeKind,
    Vec<(String, (u32, u32, u32, u64), Vec<u8>)>,
);

fn others(p: &Path) -> Vec<Volume> {
    let mut pool = open_pool(p, Mode::ReadOnly).unwrap();
    let names: Vec<_> = pool
        .volumes()
        .unwrap()
        .into_iter()
        .filter(|v| v.name != "sys")
        .map(|v| (v.name, v.kind))
        .collect();
    drop(pool);
    names
        .into_iter()
        .map(|(name, kind)| {
            let items: Vec<_> = tree(p, &name)
                .into_iter()
                .map(|(path, Item { st, data, .. })| {
                    (path, (st.uid, st.gid, st.mode, st.size), data)
                })
                .collect();
            (name, kind, items)
        })
        .collect()
}

#[test]
fn a_healthy_run_disk_gets_the_new_sys_and_nothing_else_changes() {
    let root = dir("healthy");
    let path = run_disk_path(&root);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    // Stage 3 shape: `usr` has no directories, which a build sync would add. A refresh must not.
    stage3_image(&path);
    add_home_file(&path, b"kept\n");
    let before = others(&path);
    let files = sys_list();
    let (_lock, selected) = lock_run_disk(&path).unwrap();
    refresh_run_disk(crate::guest::Guest::X86, &path, selected, Some(&files));
    let done = refresh_sys(&path, &files, 3_000_000_000);
    assert_eq!(
        done,
        Refresh::Refreshed(SyncReport {
            written: 0,
            removed: 0,
            kept: files.len()
        })
    );
    assert_sys_is(&path, &files);
    assert!(others(&path) == before);
    assert!(tree(&path, "usr").is_empty());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn an_older_sys_is_replaced_in_place() {
    let root = dir("older");
    let path = run_disk_path(&root);
    make_image(&path, 40 << 20, true, 1, &seed()).unwrap();
    let mut files = sys_list();
    sync_sys(&path, &files, 2).unwrap();
    let before = others(&path);
    files[0].data = b"sumi system image 2\n".to_vec();
    files.pop();
    let done = refresh_sys(&path, &files, 3);
    assert_eq!(
        done,
        Refresh::Refreshed(SyncReport {
            written: 1,
            removed: 1,
            kept: files.len() - 1
        })
    );
    assert_sys_is(&path, &files);
    assert!(others(&path) == before);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn unsafe_disks_are_refused_without_writing_a_byte() {
    for name in [
        "purge guard",
        "damaged gpt",
        "unsupported revision",
        "no pool",
        "no sealed sys",
    ] {
        let root = dir(&name.replace(' ', "-"));
        let path = run_disk_path(&root);
        match name {
            // 6L-2 keeps the system a start serves from `remove_volume`: made without one.
            "no sealed sys" => stage3_image_with(&path, 40 << 20, None),
            _ => make_image(&path, 40 << 20, true, 1, &seed())
                .map(drop)
                .unwrap(),
        }
        match name {
            "no pool" => fs::write(&path, vec![0; 1 << 20]).unwrap(),
            "no sealed sys" => {}
            _ => damage(name, &path),
        }
        let before = fs::read(&path).unwrap();
        let listing = snapshot(path.parent().unwrap());
        let done = refresh_sys(&path, &sys_list(), 3);
        assert!(matches!(done, Refresh::Unsafe(_)), "{name}: {done:?}");
        assert!(fs::read(&path).unwrap() == before, "{name}");
        assert_eq!(snapshot(path.parent().unwrap()), listing, "{name}");
        // And the launcher step goes on to attach it as found.
        let (_lock, selected) = lock_run_disk(&path).unwrap();
        assert_eq!(selected, Some(path.as_path()));
        refresh_run_disk(crate::guest::Guest::X86, &path, selected, Some(&sys_list()));
        assert!(fs::read(&path).unwrap() == before, "{name}");
        fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn a_missing_disk_is_not_made() {
    let root = dir("missing");
    let path = run_disk_path(&root);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    assert_eq!(refresh_sys(&path, &sys_list(), 3), Refresh::Missing);
    let (_lock, selected) = lock_run_disk(&path).unwrap();
    assert_eq!(selected, None);
    refresh_run_disk(crate::guest::Guest::X86, &path, selected, Some(&sys_list()));
    assert!(!path.exists());
    assert!(!path.with_extension("img.old").exists());
    fs::remove_dir_all(&root).unwrap();
}

/// Sets an `ro_compat` bit this build does not know in every ring slot: the pool then opens
/// read-only and refuses a writable open.
fn unknown_ro_compat(path: &Path) {
    use sumi_kurafs::{BLOCK, format::Slot};
    let mut disk = FileDisk::open(path, true).unwrap();
    let (start, len) = gpt::find(&mut disk, &KURA_POOL_TYPE).unwrap().unwrap();
    let blocks = len / BLOCK as u64;
    for at in (1..80).chain(blocks - 80..blocks - 1) {
        let off = start + at * BLOCK as u64;
        let mut block = [0; BLOCK];
        disk.read(off, &mut block).unwrap();
        if let Ok(mut slot) = Slot::decode(&block) {
            slot.ro_compat |= 1 << 62;
            disk.write(off, &slot.encode().unwrap()).unwrap();
        }
    }
    disk.flush().unwrap();
}

#[test]
fn a_disk_that_opens_read_only_but_not_for_writing_is_attached_as_found() {
    let root = dir("ro-only");
    let path = run_disk_path(&root);
    make_image(&path, 40 << 20, true, 1, &seed()).unwrap();
    unknown_ro_compat(&path);
    assert!(open_pool(&path, Mode::ReadOnly).is_ok());
    assert!(open_pool(&path, Mode::ReadWrite).is_err());
    let before = fs::read(&path).unwrap();
    let done = refresh_sys(&path, &sys_list(), 3);
    assert!(matches!(done, Refresh::Unsafe(_)), "{done:?}");
    let (_lock, selected) = lock_run_disk(&path).unwrap();
    refresh_run_disk(crate::guest::Guest::X86, &path, selected, Some(&sys_list()));
    assert!(fs::read(&path).unwrap() == before);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_sys_that_is_not_sealed_is_never_refreshed() {
    let root = dir("not-sealed");
    let path = run_disk_path(&root);
    // A `sys` that is a file volume (6L-2 no longer lets a test remove the sealed one).
    stage3_image_with(&path, 40 << 20, Some(VolumeKind::File));
    let before = fs::read(&path).unwrap();
    let done = refresh_sys(&path, &sys_list(), 4);
    assert!(matches!(done, Refresh::Unsafe(_)), "{done:?}");
    assert!(fs::read(&path).unwrap() == before);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_current_sys_is_not_committed_again() {
    let root = dir("current");
    let path = run_disk_path(&root);
    make_image(&path, 40 << 20, true, 1, &seed()).unwrap();
    let files = sys_list();
    sync_sys(&path, &files, 2).unwrap();
    let commit = |p: &Path| open_pool(p, Mode::ReadOnly).unwrap().last_commit();
    let before = commit(&path);
    let bytes = fs::read(&path).unwrap();
    let done = refresh_sys(&path, &files, 3);
    assert_eq!(
        done,
        Refresh::Refreshed(SyncReport {
            written: 0,
            removed: 0,
            kept: files.len()
        })
    );
    assert_eq!(commit(&path), before);
    assert!(fs::read(&path).unwrap() == bytes);
    fs::remove_dir_all(&root).unwrap();
}

/// What the committed state of a disk is: its last commit and the whole of `sys`.
fn committed(p: &Path) -> (u64, Vec<(String, u32, Vec<u8>)>) {
    let last = open_pool(p, Mode::ReadOnly).unwrap().last_commit();
    let sys = tree(p, "sys")
        .into_iter()
        .map(|(path, Item { st, data, .. })| (path, st.mode, data))
        .collect();
    (last, sys)
}

#[test]
fn a_failed_initial_refresh_leaves_no_committed_services() {
    let root = dir("empty-full");
    let path = run_disk_path(&root);
    make_image(&path, 40 << 20, true, 1, &seed()).unwrap();
    let (_lock, selected) = lock_run_disk(&path).unwrap();
    let before = committed(&path);
    let files = [
        file("etc/services.conf", b"services".to_vec()),
        file("share/big", vec![7; 40 << 20]),
    ];
    refresh_run_disk(crate::guest::Guest::Arm, &path, selected, Some(&files));
    assert_eq!(committed_sys_empty(&path), Some(true));
    assert!(committed(&path) == before);
    assert!(check_image(&path).unwrap().is_clean());
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(committed_sys_empty(&path), None);
}

#[test]
fn a_refresh_that_does_not_fit_commits_nothing_and_launches_as_found() {
    let root = dir("full");
    let path = run_disk_path(&root);
    make_image(&path, 40 << 20, true, 1, &seed()).unwrap();
    let usable = {
        let u = open_pool(&path, Mode::ReadOnly).unwrap().usage();
        (u.free_blocks - u.margin_blocks) * 4096
    };
    // Six files of a tenth of the free space each: the first fits, rewriting all six does not.
    let each = (usable / 10) as usize;
    let list = |seed: u8| -> Vec<crate::image::SysFile> {
        (0..6u8)
            .map(|i| crate::image::SysFile {
                path: format!("share/big{i}"),
                mode: 0o644,
                data: vec![seed ^ i; each],
            })
            .collect()
    };
    sync_sys(&path, &list(0x10), 2).unwrap();
    let before = committed(&path);
    let others_before = others(&path);
    for launch in 0..2 {
        let (_lock, selected) = lock_run_disk(&path).unwrap();
        assert_eq!(selected, Some(path.as_path()));
        let done = refresh_sys(&path, &list(0x80), 3 + launch);
        assert!(matches!(done, Refresh::Failed(_)), "{done:?}");
        refresh_run_disk(crate::guest::Guest::X86, &path, selected, Some(&list(0x80)));
        assert_eq!(committed_sys_empty(&path), Some(false));
        assert!(committed(&path) == before, "launch {launch}");
        assert!(others(&path) == others_before);
        assert!(check_image(&path).unwrap().is_clean());
    }
    // And the old `sys` is still the whole old list.
    assert_sys_is(&path, &list(0x10));
    fs::remove_dir_all(&root).unwrap();
}

fn file(path: &str, data: Vec<u8>) -> crate::image::SysFile {
    crate::image::SysFile {
        path: path.into(),
        mode: 0o755,
        data,
    }
}

#[test]
fn new_aliases_are_plain_copies_and_a_refresh_with_them_is_one_commit() {
    let root = dir("alias-ok");
    let path = run_disk_path(&root);
    make_image(&path, 40 << 20, true, 1, &seed()).unwrap();
    let tcc = vec![5; 20_000];
    let old = vec![
        file("etc/image", b"1\n".to_vec()),
        file("etc/gone", b"x".to_vec()),
        file("lib/libc.so", vec![9; 9000]),
        file("bin/tcc", tcc.clone()),
    ];
    sync_sys(&path, &old, 2).unwrap();
    let before = committed(&path).0;
    let new = vec![
        file("etc/image", b"2\n".to_vec()),
        file("lib/libc.so", vec![9; 9000]),
        file("lib/ld-musl-x86_64.so.1", vec![9; 9000]),
        file("bin/tcc", tcc.clone()),
        file("bin/cc", tcc),
    ];
    let done = refresh_sys(&path, &new, 3);
    assert!(matches!(done, Refresh::Refreshed(_)), "{done:?}");
    assert_eq!(committed(&path).0, before + 1);
    assert_sys_is(&path, &new);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_failed_refresh_with_new_aliases_commits_nothing() {
    let root = dir("alias-full");
    let path = run_disk_path(&root);
    make_image(&path, 40 << 20, true, 1, &seed()).unwrap();
    let usable = {
        let u = open_pool(&path, Mode::ReadOnly).unwrap().usage();
        (u.free_blocks - u.margin_blocks) * 4096
    };
    // Room for one big file, not for a second copy of it.
    let big = vec![5; (usable * 6 / 10) as usize];
    let old = vec![
        file("etc/image", b"1\n".to_vec()),
        file("etc/gone", b"x".to_vec()),
        file("lib/libc.so", vec![9; 9000]),
        file("bin/tcc", big.clone()),
    ];
    sync_sys(&path, &old, 2).unwrap();
    let before = committed(&path);
    let new = vec![
        file("etc/image", b"2\n".to_vec()),
        file("lib/libc.so", vec![9; 9000]),
        file("lib/ld-musl-x86_64.so.1", vec![9; 9000]),
        file("bin/tcc", big.clone()),
        file("bin/cc", big),
    ];
    let done = refresh_sys(&path, &new, 3);
    assert!(matches!(done, Refresh::Failed(_)), "{done:?}");
    assert!(committed(&path) == before);
    assert_sys_is(&path, &old);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_degraded_pool_is_refreshed_and_keeps_its_fault_mark() {
    let root = dir("degraded");
    let path = run_disk_path(&root);
    make_image(&path, 40 << 20, true, 1, &seed()).unwrap();
    {
        let mut pool = open_pool(&path, Mode::ReadWrite).unwrap();
        pool.note_diagnosed_fault();
        pool.commit(2).unwrap();
    }
    assert!(open_pool(&path, Mode::ReadOnly).unwrap().fault_recorded());
    let files = sys_list();
    let done = refresh_sys(&path, &files, 3);
    assert!(matches!(done, Refresh::Refreshed(_)), "{done:?}");
    assert_sys_is(&path, &files);
    assert!(open_pool(&path, Mode::ReadOnly).unwrap().fault_recorded());
    fs::remove_dir_all(&root).unwrap();
}

/// Owner ruling Q10 on the launch path: `run` on a disk from before the installation record
/// (6L-1) writes nothing, and its reason says how to recreate the disk, without the path the
/// launcher line already names.
#[test]
fn a_disk_from_before_the_record_is_kept_and_the_reason_says_how_to_recreate_it() {
    let root = dir("predates");
    let path = run_disk_path(&root);
    make_image(&path, 40 << 20, true, 1, &seed()).unwrap();
    strip_install_bit(&path);
    let before = fs::read(&path).unwrap();
    let why = match refresh_sys(&path, &sys_list(), 3) {
        Refresh::Unsafe(why) => why,
        other => panic!("{other:?}"),
    };
    assert!(
        why.starts_with("the pool predates the installation record"),
        "{why}"
    );
    assert!(why.contains("move it to a safe place first"), "{why}");
    assert!(why.contains("`cargo xtask kura-image --run`"), "{why}");
    assert!(!why.contains(&path.display().to_string()), "{why}");
    assert!(fs::read(&path).unwrap() == before);
}

/// Owner ruling 2026-12-19 on the launch path: a disk whose installation record names no
/// default system (made before 6L-2, or cut between `make_image`'s commit and its default) is
/// served nothing by the guest, so `run` does not refresh it: it is attached as found, the
/// reason says to recreate it (without the path the launcher line names), and neither a build
/// sync nor `make_image` keeping it writes a byte.
#[test]
fn a_disk_without_a_default_is_kept_and_the_reason_says_how_to_recreate_it() {
    let root = dir("no-default");
    let path = run_disk_path(&root);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    no_default_image(&path);
    let record = open_pool(&path, Mode::ReadOnly)
        .unwrap()
        .install_record()
        .unwrap();
    assert_eq!(record.default_system, None);
    let before = fs::read(&path).unwrap();
    let why = match refresh_sys(&path, &sys_list(), 3) {
        Refresh::Unsafe(why) => why,
        other => panic!("{other:?}"),
    };
    assert!(
        why.starts_with("the pool's installation record names no default system"),
        "{why}"
    );
    assert!(why.contains("must be recreated"), "{why}");
    assert!(why.contains("move it to a safe place first"), "{why}");
    assert!(why.contains("`cargo xtask kura-image --run`"), "{why}");
    assert!(!why.contains(&path.display().to_string()), "{why}");
    assert!(fs::read(&path).unwrap() == before);
    // The launcher step attaches it as found.
    let (_lock, selected) = lock_run_disk(&path).unwrap();
    assert_eq!(selected, Some(path.as_path()));
    refresh_run_disk(crate::guest::Guest::X86, &path, selected, Some(&sys_list()));
    assert!(fs::read(&path).unwrap() == before);
    // A build sync and `make_image` keeping it refuse it the same way.
    let e = sync_sys(&path, &sys_list(), 4).unwrap_err();
    assert!(e.contains("must be recreated"), "{e}");
    let e = make_image(&path, KURA_DISK_BYTES, false, 4, &seed()).unwrap_err();
    assert!(e.contains("must be recreated"), "{e}");
    assert!(e.contains("move it to a safe place first"), "{e}");
    assert!(!e.contains("--fresh"), "{e}");
    assert!(fs::read(&path).unwrap() == before);
    fs::remove_dir_all(&root).unwrap();
}

/// The installer can see only complete sectors. Refuse aliases of a
/// different image and files with an inaccessible tail before launch.
#[test]
fn media_attaches_only_a_whole_unaliased_target() {
    use crate::guest::Guest;
    let root = tempfile::tempdir().unwrap();
    let disk = run_disk_path(root.path());
    let other = root.path().join("protected.img");
    let mode = RunMode::InstallMedia;
    for guest in [Guest::X86, Guest::Arm] {
        let (lock, selected) = mode.attach(guest, &disk, None).unwrap();
        assert!(selected.is_none() && !disk.exists());
        drop(lock);
        File::create(&disk).unwrap().set_len(40 << 20).unwrap();
        let (lock, selected) = mode.attach(guest, &disk, Some(&sys_list())).unwrap();
        assert_eq!(selected, Some(disk.as_path()));
        assert!(all_zero(&disk).unwrap());
        drop(lock);

        fs::rename(&disk, &other).unwrap();
        std::os::unix::fs::symlink(&other, &disk).unwrap();
        assert!(mode.attach(guest, &disk, None).is_err());
        fs::remove_file(&disk).unwrap();
        fs::hard_link(&other, &disk).unwrap();
        assert!(mode.attach(guest, &disk, None).is_err());
        fs::remove_file(&other).unwrap();
        fs::write(&disk, [7; SECTOR + 1]).unwrap();
        assert!(mode.attach(guest, &disk, None).is_err());
        assert_eq!(fs::read(&disk).unwrap(), [7; SECTOR + 1]);
        fs::remove_file(&disk).unwrap();
    }
}

/// Reproduce the first durable guard, a prepared body awaiting
/// publication, and a torn publication sector. The host must refuse
/// initialization and refresh even when the sealed system and both
/// partition tables are already valid.
#[test]
fn a_prepared_unpublished_installation_is_never_refreshed_or_replaced() {
    use crate::guest::Guest;
    let guest = Guest::native().unwrap();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("disk.img");
    File::create(&path).unwrap().set_len(40 << 20).unwrap();
    let mut disk = FileDisk::open(&path, true).unwrap();
    let system = crate::image::system_manifest(guest);
    let manifest =
        crate::install::manifest_of(std::slice::from_ref(&system), guest, "fixture").unwrap();
    let read = |_: &sumi_install::Entry, offset: u64, buf: &mut [u8]| {
        let start = offset as usize;
        buf.copy_from_slice(&system.data[start..start + buf.len()]);
        true
    };
    let plan = sumi_kurafs::BlankPlan::prepare(
        &mut disk,
        &manifest,
        &system.data,
        b"timezone = UTC\n",
        1,
        || Some(random16()),
        read,
    )
    .unwrap();
    let receipt = plan.execute(&mut disk, &manifest, read, || true).unwrap();
    receipt.verify(&mut disk, &manifest).unwrap();
    assert!(check_image(&path).unwrap().is_clean());
    let mut pending = [0; SECTOR];
    disk.read(0, &mut pending).unwrap();
    drop(disk);
    pending[..446].fill(0xa5);
    let files = sys_list();
    let untouched = || {
        let before = fs::read(&path).unwrap();
        assert!(matches!(refresh_sys(&path, &files, 2), Refresh::Unsafe(_)));
        assert!(sync_sys(&path, &files, 2).is_err());
        assert!(make_image(&path, 40 << 20, false, 2, &seed()).is_err());
        assert!(keep_disk(path.clone(), 2, &seed()).is_err());
        for guest in [Guest::X86, Guest::Arm] {
            for mode in [RunMode::Ordinary, RunMode::InstallMedia] {
                let (_lock, selected) = mode.attach(guest, &path, Some(&files)).unwrap();
                assert_eq!(selected, Some(path.as_path()));
                assert!(fs::read(&path).unwrap() == before);
            }
        }
    };
    let mut torn = pending;
    torn[..445].fill(0);
    for marker in [pending, torn] {
        FileDisk::open(&path, true)
            .unwrap()
            .write(0, &marker)
            .unwrap();
        untouched();
    }
    // The same pending MBR before any body, pool or GPT write.
    let guard = File::create(&path).unwrap();
    guard.set_len(40 << 20).unwrap();
    guard.write_all_at(&pending, 0).unwrap();
    drop(guard);
    untouched();
}
