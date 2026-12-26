//! The run disk recipe: `kura-image --run` makes a disk the size `run` expects, and every
//! message that tells a person to make one names it.

use super::*;
use crate::guest::Guest;

fn args(list: &[&str]) -> Result<ImageArgs, String> {
    parse_image_args(list.iter().map(|s| s.to_string()), "usage")
}

#[test]
fn image_args_take_run_fresh_and_first_boot() {
    assert_eq!(args(&[]).unwrap(), ImageArgs::default());
    let all = args(&["--run", "--fresh", "--first-boot"]).unwrap();
    assert!(all.run && all.fresh && all.first_boot);
    assert!(args(&["--run", "--seed-accounts"]).is_ok());
    assert!(args(&["--run", "--console"]).is_ok());
    assert!(args(&["--run", "--first-boot", "--seed-accounts"]).is_err());
    assert!(args(&["--seed-accounts"]).is_err());
    assert!(args(&["--console"]).is_err());
    assert!(
        args(&["--big"])
            .unwrap_err()
            .contains("unknown argument `--big`")
    );
}

/// A run disk is its own file, so the 128 MiB Kura disk the boot checks use is never replaced
/// by it, and it is [`RUN_DISK_BYTES`] long, the size `run`'s `/sys` refresh needs.
#[test]
fn a_run_image_is_run_sized_and_apart_from_the_kura_image() {
    assert_eq!(RUN_DISK_BYTES, 512 << 20);
    assert_eq!(
        image_target(Guest::X86, false),
        ("target/sumi/kura.img", KURA_DISK_BYTES)
    );
    assert_eq!(
        image_target(Guest::Arm, false),
        ("target/sumi/aarch64/kura.img", KURA_DISK_BYTES)
    );
    assert_eq!(
        image_target(Guest::X86, true),
        ("target/sumi/run-disk.img", RUN_DISK_BYTES)
    );
    assert_eq!(
        image_target(Guest::Arm, true),
        ("target/sumi/aarch64/run-disk.img", RUN_DISK_BYTES)
    );
}

#[test]
fn a_missing_run_disk_says_to_make_a_run_image() {
    let x86 = no_run_disk_message(Guest::X86, Path::new("/r/run/disk.img"));
    assert!(
        x86.contains("`cargo xtask --arch x86_64 kura-image --run`"),
        "{x86}"
    );
    assert!(x86.contains("copy target/sumi/run-disk.img there"), "{x86}");
    let arm = no_run_disk_message(Guest::Arm, Path::new("/r/run/aarch64/disk.img"));
    assert!(
        arm.contains("`cargo xtask --arch aarch64 kura-image --run`"),
        "{arm}"
    );
    assert!(
        arm.contains("copy target/sumi/aarch64/run-disk.img there"),
        "{arm}"
    );
}

#[test]
fn the_way_to_recreate_a_disk_makes_a_run_image() {
    assert!(RECREATE_AT_THIS_PATH.contains("`cargo xtask kura-image --run`"));
}

/// A refresh that runs out of room on a disk smaller than a run disk (a 128 MiB Kura disk
/// copied into place) says so and how to make one of the right size; a run-sized disk gets no
/// such line.
#[test]
fn a_full_disk_smaller_than_a_run_disk_is_named() {
    let hint = too_small_hint(Guest::Arm, KURA_DISK_BYTES).unwrap();
    assert!(hint.contains("128 MiB"), "{hint}");
    assert!(hint.contains("512 MiB"), "{hint}");
    assert!(
        hint.contains("`cargo xtask --arch aarch64 kura-image --run`"),
        "{hint}"
    );
    assert_eq!(too_small_hint(Guest::Arm, RUN_DISK_BYTES), None);
    assert_eq!(too_small_hint(Guest::X86, RUN_DISK_BYTES + 1), None);
}

/// A refusal of `kura-image --run` names `--run` (and `--arch aarch64` on ARM), so its way out
/// replaces the run disk it refused and not the Kura disk.
#[test]
fn a_refusal_names_the_command_for_the_disk_asked_for() {
    let p = std::env::temp_dir().join(format!("sumi-recipe-{}", std::process::id()));
    fs::create_dir_all(&p).unwrap();
    let disk = p.join("run-disk.img");
    fs::write(&disk, b"not a disk").unwrap();
    let e = make_image(&disk, RUN_DISK_BYTES, false, 1, &super::tests::seed()).unwrap_err();
    assert!(
        e.contains("cargo xtask kura-image --fresh replaces it"),
        "{e}"
    );
    let arm = own_replace_hint(&e, Guest::Arm, true);
    assert!(
        arm.contains("cargo xtask --arch aarch64 kura-image --run --fresh replaces it"),
        "{arm}"
    );
    let x86 = own_replace_hint(&e, Guest::X86, false);
    assert_eq!(
        x86,
        e.replace("xtask kura-image", "xtask --arch x86_64 kura-image")
    );
    let first = own_replace_hint(
        "only with cargo xtask kura-image --first-boot --fresh",
        Guest::X86,
        true,
    );
    assert_eq!(
        first,
        "only with cargo xtask --arch x86_64 kura-image --run --first-boot --fresh"
    );
    assert_eq!(fs::read(&disk).unwrap(), b"not a disk");
    let _ = fs::remove_dir_all(&p);
}

/// Only shipped configuration is copied. The staging disk, any local
/// credentials, and every lock are confined to this test's directory.
fn isolated_build() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    fs::create_dir_all(root.join("user/conf")).unwrap();
    for (_, src) in crate::image::config_files(crate::image::Ramdisk::Normal, false) {
        fs::copy(checkout.join(src), root.join(src)).unwrap();
    }
    dir
}

#[test]
fn an_old_run_image_needs_explicit_replacement_before_copying() {
    let dir = isolated_build();
    let root = dir.path();
    for (guest, arch) in [(Guest::Arm, "aarch64"), (Guest::X86, "x86_64")] {
        let disk = root.join(run_image(guest));
        make_image(&disk, 256 << 20, true, 1, &super::tests::seed()).unwrap();
        let run =
            |args: &[&str]| image_command(root, guest, args.iter().map(|a| a.to_string()), "usage");
        let message = run(&["--run"]).unwrap_err();
        assert!(message.contains("256 MiB"), "{message}");
        assert!(message.contains("512 MiB"), "{message}");
        assert!(
            message.contains(&format!(
                "cargo xtask --arch {arch} kura-image --run --fresh"
            )),
            "{message}"
        );
        assert_eq!(fs::metadata(&disk).unwrap().len(), 256 << 20);
        assert!(check_image(&disk).unwrap().is_clean());
        assert!(run(&["--run", "--fresh", "--console"]).unwrap());
        assert_eq!(fs::metadata(&disk).unwrap().len(), 512 << 20);
        assert!(run(&["--run"]).unwrap());
        assert!(check_image(&disk).unwrap().is_clean());
    }
}

/// The same desktop has two independent account choices on either guest.
/// An unreadable seed must affect only an explicit request to import it.
#[test]
fn run_desktop_installs_edit_once_with_or_without_accounts() {
    use super::tests::{assert_volume_is, sys_file, tree};
    let dir = isolated_build();
    let root = dir.path();
    fs::create_dir(root.join("conf")).unwrap();
    let local = root.join(crate::accounts::LOCAL);
    let editor = vec![
        sys_file("Edit.app/app.toml", 0o644, b"manifest"),
        sys_file("Edit.app/bin/Edit", 0o755, b"example"),
    ];
    for guest in [Guest::X86, Guest::Arm] {
        let disk = root.join(run_image(guest));
        let build = |list: &[&str]| create_image(root, guest, args(list)?, || Ok(editor.clone()));
        let setup = || {
            let mut pool = open_pool(&disk, Mode::ReadOnly).unwrap();
            assert!(pool.awaiting_first_administrator());
            assert!(pool.volume(ACCOUNTD_STORAGE).unwrap().is_none());
            assert_eq!(
                tree(&disk, "etc").keys().collect::<Vec<_>>(),
                ["console.conf", "models.toml"]
            );
        };
        fs::write(&local, b"# no users yet").unwrap();
        let explicit = args(&["--run", "--seed-accounts"]).unwrap();
        let err = create_image(root, guest, explicit, || {
            panic!("built Edit for a bad seed")
        })
        .unwrap_err();
        assert!(err.contains(crate::accounts::LOCAL));
        assert!(!disk.exists());
        fs::write(&local, b"invalid").unwrap();
        assert!(build(&["--run"]).unwrap());
        setup();
        assert_volume_is(&disk, "applications", &editor);

        // A modified file and a missing executable stay that way through
        // both staging-image reuse and an ordinary launch's /sys refresh.
        let apps = tree(&disk, "applications");
        let mut pool = open_pool(&disk, Mode::ReadWrite).unwrap();
        let vol = pool.volume("applications").unwrap().unwrap();
        let now = now_ns();
        pool.write(vol, apps["Edit.app/app.toml"].obj, 0, b"modified", now)
            .unwrap();
        pool.unlink(vol, apps["Edit.app/bin"].obj, b"Edit", now)
            .unwrap();
        pool.commit(now).unwrap();
        drop(pool);
        assert!(
            image_command(
                root,
                guest,
                ["--run", "--seed-accounts"].map(String::from).into_iter(),
                "usage"
            )
            .unwrap()
        );
        assert!(build(&["--run", "--first-boot"]).is_err());
        assert!(build(&["--run", "--seed-accounts", "--fresh"]).is_err());
        let source = sys_file(
            "share/applications/Edit.app/bin/Edit",
            0o755,
            b"replacement",
        );
        assert!(matches!(
            refresh_sys(&disk, &[source], now_ns()),
            Refresh::Refreshed(_)
        ));
        let kept = tree(&disk, "applications");
        assert_eq!(kept["Edit.app/app.toml"].data, b"modified");
        assert!(!kept.contains_key("Edit.app/bin/Edit"));
        setup();

        assert!(build(&["--run", "--first-boot", "--fresh"]).unwrap());
        setup();
        assert_volume_is(&disk, "applications", &editor);
        fs::write(
            &local,
            b"carol:1000:1000:Carol:/bin/fude:admin:fixture-pw\n",
        )
        .unwrap();
        assert!(build(&["--run", "--seed-accounts", "--fresh"]).unwrap());
        let pool = open_pool(&disk, Mode::ReadOnly).unwrap();
        assert!(pool.install_record().unwrap().provisioned.is_some());
        drop(pool);
        assert!(
            tree(&disk, ACCOUNTD_STORAGE)["passwd"]
                .data
                .windows(6)
                .any(|s| s == b"carol:")
        );
        assert_volume_is(&disk, "applications", &editor);

        let console = args(&["--run", "--console", "--fresh"]).unwrap();
        assert!(create_image(root, guest, console, || panic!("built Edit for a console")).unwrap());
        setup();
        assert!(tree(&disk, "applications").is_empty());
    }
}

/// The assistant's design, §4.1: a new run disk names the model server on the Mac that runs the
/// guest, in both account choices. A disk for tests or development names none: `--first-boot`
/// without `--run`, and the image without options.
#[test]
fn only_the_run_disk_names_the_mac() {
    use super::tests::tree;
    let dir = isolated_build();
    let root = dir.path();
    fs::create_dir(root.join("conf")).unwrap();
    fs::write(
        root.join(crate::accounts::LOCAL),
        b"carol:1000:1000:Carol:/bin/fude:admin:fixture-pw\n",
    )
    .unwrap();
    let guest = Guest::Arm;
    let etc = |list: &[&str], image: &str| {
        assert!(create_image(root, guest, args(list).unwrap(), || Ok(Vec::new())).unwrap());
        tree(&root.join(image), "etc")
    };
    for list in [
        &["--run", "--fresh"][..],
        &["--run", "--first-boot", "--fresh"],
        &["--run", "--seed-accounts", "--fresh"],
        &["--run", "--console", "--fresh"],
    ] {
        let etc = etc(list, run_image(guest));
        let file = &etc["models.toml"];
        assert_eq!(
            str::from_utf8(&file.data).unwrap(),
            "\
# The language models that programs may ask, through llmd (/svc/llm). Only an administrator
# changes this file. llmd reads it again when it changes.
default = \"mac\"

[model.mac]
kind = \"chat-completions\"
# The Mac that runs this machine: 10.0.2.2 is its address in QEMU's own network.
address = \"http://10.0.2.2:8081/v1\"
# llmd asks the server which model it has. If it has several, name one here: model = \"...\"
place = \"My Mac\"
# This address never leaves the Mac. That of another computer must be https.
plain_http = true
# The model may ask Sumi for the open windows, and for what is in them, during an answer.
tools = true
# What the model is, for people.
called = \"Qwen3.8 27B\"
# How hard it thinks: none, low or medium. Without this line the server decides.
effort = \"medium\"
",
            "{list:?}"
        );
        let st = &file.st;
        assert_eq!((st.uid, st.gid, st.mode), (0, 0, 0o644), "{list:?}");
    }
    let (kura, _) = image_target(guest, false);
    for list in [&["--fresh"][..], &["--first-boot", "--fresh"]] {
        let etc = etc(list, kura);
        assert!(etc.contains_key("console.conf"), "{list:?}");
        assert!(!etc.contains_key("models.toml"), "{list:?}");
    }
}

/// Exercise the real bundle on each new persistent desktop, with staging
/// files restricted to a temporary directory. No local account is present.
#[test]
#[ignore = "builds the real editor with both guest toolchains"]
fn desktop_editor_bundles_reach_first_boot_disks() {
    let dir = isolated_build();
    let checkout = crate::workspace_root();
    for guest in [Guest::X86, Guest::Arm] {
        let bundle = crate::sdk::editor_files(&checkout, guest, false).unwrap();
        let disk = dir.path().join(run_image(guest));
        let options = args(&["--run"]).unwrap();
        assert!(create_image(dir.path(), guest, options, || Ok(bundle.clone())).unwrap());
        assert!(check_image(&disk).unwrap().is_clean());
        assert!(
            open_pool(&disk, Mode::ReadOnly)
                .unwrap()
                .awaiting_first_administrator()
        );
        super::tests::assert_volume_is(&disk, "applications", &bundle);
    }
}

#[test]
fn a_failed_build_or_a_link_cannot_destroy_the_previous_image() {
    let dir = isolated_build();
    let root = dir.path();
    let disk = root.join(run_image(Guest::Arm));
    let live = root.join("live.img");
    fs::create_dir_all(disk.parent().unwrap()).unwrap();
    fs::write(&live, b"existing").unwrap();
    std::os::unix::fs::symlink(&live, &disk).unwrap();
    let fresh = || args(&["--run", "--fresh"]).unwrap();
    assert!(create_image(root, Guest::Arm, fresh(), || panic!("followed link")).is_err());
    assert_eq!(fs::read(&live).unwrap(), b"existing");
    fs::remove_file(&disk).unwrap();
    fs::rename(&live, &disk).unwrap();
    // The bad bundle fails during pool creation, after formatting has
    // started. The previous staging image must still be intact.
    let bad = super::tests::sys_file("Edit.app/app.toml", 0o644, b"duplicate");
    assert!(create_image(root, Guest::Arm, fresh(), || Ok(vec![bad.clone(), bad])).is_err());
    assert_eq!(fs::read(&disk).unwrap(), b"existing");
}

/// Fresh desktop and scripted boots use the same formatter with a
/// disposable pathname. An alias must never make that a live disk.
#[test]
fn disposable_format_refuses_links_including_a_missing_destination() {
    let dir = tempfile::tempdir().unwrap();
    let live = dir.path().join("live.img");
    let scratch = dir.path().join("scratch.img");
    let make = |fresh| make_image(&scratch, 40 << 20, fresh, 1, &super::tests::seed());
    std::os::unix::fs::symlink(&live, &scratch).unwrap();
    assert!(make(false).is_err());
    assert!(!live.exists());
    fs::write(&live, b"established").unwrap();
    assert!(make(true).is_err());
    assert_eq!(fs::read(&live).unwrap(), b"established");
    fs::remove_file(&scratch).unwrap();
    fs::hard_link(&live, &scratch).unwrap();
    assert!(make(true).is_err());
    assert_eq!(fs::read(&live).unwrap(), b"established");
}
