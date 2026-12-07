//! Builds the userspace programs in `user/` (static, non-PIE ELF executables).

use std::path::{Path, PathBuf};
use std::process::Command;

/// A userspace binary the kernel embeds (`include_bytes!(env!(..))`).
struct Program {
    package: &'static str,
    bin: &'static str,
    /// The environment variable through which the kernel build finds the ELF.
    env: &'static str,
    /// Only embedded in ktest builds (a test fixture).
    test_only: bool,
}

const PROGRAMS: &[Program] = &[
    Program {
        package: "init",
        bin: "init",
        env: "SUMI_INIT_ELF",
        test_only: false,
    },
    Program {
        package: "echo",
        bin: "echo",
        env: "SUMI_ECHO_ELF",
        test_only: false,
    },
    Program {
        package: "cores",
        bin: "cores",
        env: "SUMI_CORES_ELF",
        test_only: false,
    },
    Program {
        package: "testprogs",
        bin: "fault_null",
        env: "SUMI_TEST_FAULT_NULL_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "bad_ptr",
        env: "SUMI_TEST_BAD_PTR_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "handle_rules",
        env: "SUMI_TEST_HANDLE_RULES_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "exit_zero",
        env: "SUMI_TEST_EXIT_ZERO_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "chan_rules",
        env: "SUMI_TEST_CHAN_RULES_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "wait_rules",
        env: "SUMI_TEST_WAIT_RULES_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "vmo_rules",
        env: "SUMI_TEST_VMO_RULES_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "spawner",
        env: "SUMI_TEST_SPAWNER_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "spawn_rules",
        env: "SUMI_TEST_SPAWN_RULES_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "spin",
        env: "SUMI_TEST_SPIN_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "blocker",
        env: "SUMI_TEST_BLOCKER_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "hoarder",
        env: "SUMI_TEST_HOARDER_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "authority_rules",
        env: "SUMI_TEST_AUTHORITY_RULES_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "spawn_as",
        env: "SUMI_TEST_SPAWN_AS_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "pingpong",
        env: "SUMI_TEST_PINGPONG_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "chan_storm",
        env: "SUMI_TEST_CHAN_STORM_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "copy_fault",
        env: "SUMI_TEST_COPY_FAULT_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "read_fault",
        env: "SUMI_TEST_READ_FAULT_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "spawn_fault",
        env: "SUMI_TEST_SPAWN_FAULT_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "fpu_tls",
        env: "SUMI_TEST_FPU_TLS_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "simd_fault",
        env: "SUMI_TEST_SIMD_FAULT_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "thread_rules",
        env: "SUMI_TEST_THREAD_RULES_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "thread_race",
        env: "SUMI_TEST_THREAD_RACE_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "prio_spin",
        env: "SUMI_TEST_PRIO_SPIN_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "futex_rules",
        env: "SUMI_TEST_FUTEX_RULES_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "thread_storm",
        env: "SUMI_TEST_THREAD_STORM_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "port_rules",
        env: "SUMI_TEST_PORT_RULES_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "timer_rules",
        env: "SUMI_TEST_TIMER_RULES_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "quota_rules",
        env: "SUMI_TEST_QUOTA_RULES_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "wx_rules",
        env: "SUMI_TEST_WX_RULES_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "irq_rules",
        env: "SUMI_TEST_IRQ_RULES_ELF",
        test_only: true,
    },
    Program {
        package: "testprogs",
        bin: "hw_rules",
        env: "SUMI_TEST_HW_RULES_ELF",
        test_only: true,
    },
];

/// Builds the programs the kernel embeds (the test fixtures too if `ktest`) into
/// `target/user`. Returns, for each, the environment variable the kernel build reads and the
/// path of the ELF.
///
/// `x86_64-unknown-none` defaults to static-pie (an `ET_DYN` image, which the kernel's ELF
/// loader rejects), so programs are built with `-C relocation-model=static`, and linked at
/// `0x400000` by `user/sumi-rt/user.ld`. They are built without debuginfo (the workspace
/// release profile has it on), so the images embedded in the kernel stay small.
pub fn build(root: &Path, ktest: bool) -> Result<Vec<(&'static str, PathBuf)>, String> {
    let programs: Vec<&Program> = PROGRAMS.iter().filter(|p| ktest || !p.test_only).collect();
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
        .env("CARGO_PROFILE_RELEASE_DEBUG", "false")
        .env("CARGO_PROFILE_RELEASE_STRIP", "debuginfo")
        .args(["build", "--target", "x86_64-unknown-none", "--release"])
        .args(["--target-dir", "target/user"]);
    let mut packages: Vec<&str> = programs.iter().map(|p| p.package).collect();
    packages.dedup();
    for package in packages {
        cmd.args(["-p", package]);
    }
    for p in &programs {
        cmd.args(["--bin", p.bin]);
    }
    let status = cmd
        .status()
        .map_err(|e| format!("failed to run {cmd:?}: {e}"))?;
    if !status.success() {
        return Err(format!("{cmd:?} failed with {status}"));
    }
    let out = root.join("target/user/x86_64-unknown-none/release");
    Ok(programs.iter().map(|p| (p.env, out.join(p.bin))).collect())
}
