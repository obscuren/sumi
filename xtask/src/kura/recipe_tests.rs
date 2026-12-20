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
    assert!(args(&["--big"]).unwrap_err().contains("unknown argument `--big`"));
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
    assert!(x86.contains("`cargo xtask --arch x86_64 kura-image --run`"), "{x86}");
    assert!(x86.contains("copy target/sumi/run-disk.img there"), "{x86}");
    let arm = no_run_disk_message(Guest::Arm, Path::new("/r/run/aarch64/disk.img"));
    assert!(arm.contains("`cargo xtask --arch aarch64 kura-image --run`"), "{arm}");
    assert!(arm.contains("copy target/sumi/aarch64/run-disk.img there"), "{arm}");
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
    assert!(hint.contains("`cargo xtask --arch aarch64 kura-image --run`"), "{hint}");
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
    assert!(e.contains("cargo xtask kura-image --fresh replaces it"), "{e}");
    let arm = own_replace_hint(&e, Guest::Arm, true);
    assert!(arm.contains("cargo xtask --arch aarch64 kura-image --run --fresh replaces it"), "{arm}");
    let x86 = own_replace_hint(&e, Guest::X86, false);
    assert_eq!(x86, e.replace("xtask kura-image", "xtask --arch x86_64 kura-image"));
    let first = own_replace_hint("only with cargo xtask kura-image --first-boot --fresh", Guest::X86, true);
    assert_eq!(first, "only with cargo xtask --arch x86_64 kura-image --run --first-boot --fresh");
    assert_eq!(fs::read(&disk).unwrap(), b"not a disk");
    let _ = fs::remove_dir_all(&p);
}

#[test]
fn an_old_run_image_needs_explicit_replacement_before_copying() {
    let root = std::env::temp_dir().join(format!("sumi-old-run-{}", std::process::id()));
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    fs::create_dir_all(root.join("user/conf")).unwrap();
    for (_, src) in crate::image::config_files(crate::image::Ramdisk::Normal, false) {
        fs::copy(checkout.join(src), root.join(src)).unwrap();
    }
    for (guest, arch) in [(Guest::Arm, "aarch64"), (Guest::X86, "x86_64")] {
        let disk = root.join(run_image(guest));
        make_image(&disk, 256 << 20, true, 1, &super::tests::seed()).unwrap();
        let run = |args: &[&str]| {
            image_command(&root, guest, args.iter().map(|s| s.to_string()), "usage")
        };
        let message = run(&["--run"]).unwrap_err();
        assert!(message.contains("256 MiB"), "{message}");
        assert!(message.contains("512 MiB"), "{message}");
        assert!(message.contains(&format!("cargo xtask --arch {arch} kura-image --run --fresh")), "{message}");
        assert_eq!(fs::metadata(&disk).unwrap().len(), 256 << 20);
        assert!(check_image(&disk).unwrap().is_clean());
        assert!(run(&["--run", "--fresh"]).unwrap());
        assert_eq!(fs::metadata(&disk).unwrap().len(), 512 << 20);
        assert!(run(&["--run"]).unwrap());
        assert!(check_image(&disk).unwrap().is_clean());
    }
    fs::remove_dir_all(&root).unwrap();
}
