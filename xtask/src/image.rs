//! Builds the kernel and assembles the UEFI boot directory (ESP) with Limine.

use std::fs;
use std::path::Path;
use std::process::Command;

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

pub fn build(root: &Path, cmdline: &str, ktest: bool) -> Result<(), String> {
    if cmdline.contains(['\n', '\r']) {
        return Err("the kernel command line must not contain a newline".into());
    }
    let programs = crate::user::build(root, ktest)?;
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let mut build = Command::new(&cargo);
    // The kernel embeds the userspace programs (`include_bytes!(env!(..))`).
    build
        .current_dir(root)
        .envs(programs)
        .env(
            "RUSTFLAGS",
            "-C code-model=kernel -C relocation-model=static",
        )
        .args([
            "build",
            "-p",
            "sumi-kernel",
            "--target",
            "x86_64-unknown-none",
            "--release",
        ])
        .args(["--target-dir", "target/kernel"]);
    if ktest {
        build.args(["--features", "ktest"]);
    }
    run(&mut build)?;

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
    let conf = format!(
        "timeout: 0\n/Sumi\n    protocol: limine\n    path: boot():/boot/sumi-kernel\n    cmdline: {cmdline}\n"
    );
    fs::write(esp.join("boot/limine/limine.conf"), conf).map_err(io)?;

    let vars = sumi.join("ovmf-vars.fd");
    if !vars.exists() {
        fs::copy(OVMF_VARS_TEMPLATE, &vars).map_err(io)?;
    }
    Ok(())
}
