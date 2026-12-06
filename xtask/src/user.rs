//! Builds the userspace programs in `user/` (static, non-PIE ELF executables).

use std::path::{Path, PathBuf};
use std::process::Command;

/// Userspace binaries to build (each a package in `user/` linked against `sumi-rt`).
const PROGRAMS: &[&str] = &["init"];

/// Builds every program in [`PROGRAMS`] into `target/user` and returns the path of `init`.
///
/// `x86_64-unknown-none` defaults to static-pie (an `ET_DYN` image, which the kernel's ELF
/// loader rejects), so programs are built with `-C relocation-model=static`, and linked at
/// `0x400000` by `user/sumi-rt/user.ld`.
pub fn build(root: &Path) -> Result<PathBuf, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let script = root.join("user/sumi-rt/user.ld");
    let mut cmd = Command::new(&cargo);
    cmd.current_dir(root)
        .env(
            "RUSTFLAGS",
            format!(
                "-C relocation-model=static -C code-model=small -C link-arg=-T{}",
                script.display()
            ),
        )
        .args(["build", "--target", "x86_64-unknown-none", "--release"])
        .args(["--target-dir", "target/user"]);
    for p in PROGRAMS {
        cmd.args(["-p", p]);
    }
    let status = cmd
        .status()
        .map_err(|e| format!("failed to run {cmd:?}: {e}"))?;
    if !status.success() {
        return Err(format!("{cmd:?} failed with {status}"));
    }
    Ok(root.join("target/user/x86_64-unknown-none/release/init"))
}
