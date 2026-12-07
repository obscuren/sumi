//! Builds the kernel and assembles the UEFI boot directory (ESP) with Limine and the initial
//! ramdisk.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use sumi_initrd::Writer;

const LIMINE_TAG: &str = "v11.2.1-binary";
const LIMINE_URL: &str = "https://codeberg.org/Limine/Limine.git";
const OVMF_VARS_TEMPLATE: &str = "/opt/homebrew/share/qemu/edk2-i386-vars.fd";

fn run(cmd: &mut Command) -> Result<(), String> {
    let status = cmd
        .status()
        .map_err(|e| format!("failed to run {cmd:?}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{cmd:?} failed with {status}"))
    }
}

/// The ramdisk's path in the ESP (and so `boot():/boot/sumi.initrd` for Limine).
const INITRD: &str = "boot/sumi.initrd";

/// The configuration files the ramdisk holds: `(ramdisk path, source)`.
const CONFIG_FILES: &[(&str, &str)] = &[
    ("etc/services.conf", "user/conf/services.conf"),
    ("etc/drivers.conf", "user/conf/drivers.conf"),
];

/// The services boot's test ramdisk replaces these of [`CONFIG_FILES`].
const TEST_CONFIG_FILES: &[(&str, &str)] = &[("etc/services.conf", "user/testconf/services.conf")];

/// The configuration files of a ramdisk (the test ramdisk's if `test_ramdisk`).
fn config_files(test_ramdisk: bool) -> Vec<(&'static str, &'static str)> {
    CONFIG_FILES
        .iter()
        .map(|&(path, src)| {
            let test = TEST_CONFIG_FILES.iter().find(|(p, _)| *p == path);
            match test {
                Some(&(_, test_src)) if test_ramdisk => (path, test_src),
                _ => (path, src),
            }
        })
        .collect()
}

/// A cargo command (`build`, `clippy`) for the kernel crate, with the environment its build
/// needs: the userspace programs it embeds (`include_bytes!(env!(..))`) and the kernel code
/// model. Also returns the ramdisk programs (all of them built here first; the test services
/// too if `test_ramdisk`).
fn kernel_cargo(
    root: &Path,
    subcommand: &str,
    ktest: bool,
    test_ramdisk: bool,
) -> Result<(Command, crate::user::Elfs), String> {
    let programs = crate::user::build(root, ktest, test_ramdisk)?;
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let mut cmd = Command::new(&cargo);
    cmd.current_dir(root)
        .envs(programs.embedded)
        .env(
            "RUSTFLAGS",
            "-C code-model=kernel -C relocation-model=static",
        )
        .args([
            subcommand,
            "-p",
            "sumi-kernel",
            "--target",
            "x86_64-unknown-none",
            "--release",
        ])
        .args(["--target-dir", "target/kernel"]);
    if ktest {
        cmd.args(["--features", "ktest"]);
    }
    Ok((cmd, programs.ramdisk))
}

/// Packs the ramdisk (design spec §8.1): a ustar archive of `programs` (`(ramdisk path, ELF)`),
/// the configuration files ([`config_files`]), and a directory entry for each directory they
/// lie in.
fn ramdisk(
    root: &Path,
    programs: &[(&str, PathBuf)],
    test_ramdisk: bool,
) -> Result<Vec<u8>, String> {
    let mut files: Vec<(&str, PathBuf)> = programs.to_vec();
    files.extend(
        config_files(test_ramdisk)
            .into_iter()
            .map(|(path, src)| (path, root.join(src))),
    );
    let dirs: BTreeSet<&str> = files
        .iter()
        .flat_map(|(path, _)| path.match_indices('/').map(|(i, _)| &path[..i]))
        .collect();
    let mut w = Writer::new();
    for dir in dirs {
        w.add_dir(dir)
            .map_err(|e| format!("ramdisk: directory {dir}: {e:?}"))?;
    }
    for (path, src) in files {
        let data = fs::read(&src).map_err(|e| format!("cannot read {}: {e}", src.display()))?;
        w.add_file(path, &data)
            .map_err(|e| format!("ramdisk: {path}: {e:?}"))?;
    }
    Ok(w.finish())
}

/// Runs clippy on the kernel (with the `ktest` feature, so the tests are checked too); any
/// finding is an error.
pub fn clippy(root: &Path) -> Result<(), String> {
    let (mut cmd, _) = kernel_cargo(root, "clippy", true, false)?;
    let status = cmd
        .args(["--", "-D", "warnings"])
        .status()
        .map_err(|e| format!("failed to run cargo clippy: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("cargo clippy on the kernel failed with {status}"))
    }
}

/// Builds the kernel (`ktest` or not) and the ESP; the ramdisk is the services boot's test
/// ramdisk if `test_ramdisk` (the test services, and `user/testconf/services.conf` as
/// `etc/services.conf`).
pub fn build(root: &Path, cmdline: &str, ktest: bool, test_ramdisk: bool) -> Result<(), String> {
    if cmdline.contains(['\n', '\r']) {
        return Err("the kernel command line must not contain a newline".into());
    }
    let (mut cargo, programs) = kernel_cargo(root, "build", ktest, test_ramdisk)?;
    run(&mut cargo)?;

    let limine = root.join("target/limine");
    if !limine.exists() {
        run(Command::new("git")
            .args([
                "-c",
                "advice.detachedHead=false",
                "clone",
                "--quiet",
                "--depth",
                "1",
                "--branch",
                LIMINE_TAG,
                LIMINE_URL,
            ])
            .arg(&limine))?;
    }

    let sumi = root.join("target/sumi");
    let esp = sumi.join("esp");
    match fs::remove_dir_all(&esp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot remove {}: {e}", esp.display())),
    }
    let io = |e: std::io::Error| e.to_string();
    fs::create_dir_all(esp.join("EFI/BOOT")).map_err(io)?;
    fs::create_dir_all(esp.join("boot/limine")).map_err(io)?;
    fs::copy(limine.join("BOOTX64.EFI"), esp.join("EFI/BOOT/BOOTX64.EFI")).map_err(io)?;
    fs::copy(
        root.join("target/kernel/x86_64-unknown-none/release/sumi-kernel"),
        esp.join("boot/sumi-kernel"),
    )
    .map_err(io)?;
    fs::write(esp.join(INITRD), ramdisk(root, &programs, test_ramdisk)?).map_err(io)?;
    // `module_path` as Limine v11's CONFIG.md gives it for the Limine protocol.
    let conf = format!(
        "timeout: 0\n/Sumi\n    protocol: limine\n    path: boot():/boot/sumi-kernel\n    module_path: boot():/{INITRD}\n    cmdline: {cmdline}\n"
    );
    fs::write(esp.join("boot/limine/limine.conf"), conf).map_err(io)?;

    let vars = sumi.join("ovmf-vars.fd");
    if !vars.exists() {
        fs::copy(OVMF_VARS_TEMPLATE, &vars).map_err(io)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_test_ramdisk_swaps_services_conf_only() {
        let normal = config_files(false);
        assert_eq!(normal, CONFIG_FILES.to_vec());
        let test = config_files(true);
        assert_eq!(
            test,
            vec![
                ("etc/services.conf", "user/testconf/services.conf"),
                ("etc/drivers.conf", "user/conf/drivers.conf"),
            ]
        );
    }
}
