//! Builds the userspace programs in `user/` (static, non-PIE ELF executables): those the
//! kernel embeds in ktest builds (test fixtures) and those packed into the ramdisk.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Which ramdisks hold a program.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ramdisk {
    /// Every ramdisk.
    All,
    /// Only the services boot's test ramdisk (test services).
    TestOnly,
}

/// A userspace program and where its ELF goes (pre-flight ruling F27).
struct Program {
    package: &'static str,
    bin: &'static str,
    /// The environment variable through which a ktest kernel build embeds the ELF
    /// (`include_bytes!(env!(..))`); non-test kernels embed no program.
    embed: Option<&'static str>,
    /// Its path in the ramdisk, and which ramdisks hold it.
    initrd: Option<(&'static str, Ramdisk)>,
}

impl Program {
    fn embedded(&self, ktest: bool) -> Option<&'static str> {
        self.embed.filter(|_| ktest)
    }

    fn in_ramdisk(&self, test_ramdisk: bool) -> Option<&'static str> {
        match self.initrd {
            Some((path, Ramdisk::All)) => Some(path),
            Some((path, Ramdisk::TestOnly)) if test_ramdisk => Some(path),
            _ => None,
        }
    }
}

const PROGRAMS: &[Program] = &[
    Program {
        package: "init",
        bin: "init",
        embed: None,
        initrd: Some(("bin/init", Ramdisk::All)),
    },
    Program {
        package: "echo",
        bin: "echo",
        embed: None,
        initrd: Some(("bin/echo", Ramdisk::All)),
    },
    Program {
        package: "cores",
        bin: "cores",
        // `cores_demo_counts_exact` runs the embedded copy.
        embed: Some("SUMI_CORES_ELF"),
        initrd: Some(("bin/cores", Ramdisk::All)),
    },
    Program {
        package: "nsd",
        bin: "nsd",
        // `ns_end_to_end` runs the embedded copy; `init` starts it from the ramdisk.
        embed: Some("SUMI_NSD_ELF"),
        initrd: Some(("bin/nsd", Ramdisk::All)),
    },
    Program {
        package: "supervisor",
        bin: "supervisor",
        embed: None,
        initrd: Some(("bin/supervisor", Ramdisk::All)),
    },
    Program {
        package: "devd",
        bin: "devd",
        embed: None,
        initrd: Some(("bin/devd", Ramdisk::All)),
    },
    Program {
        package: "i8042",
        bin: "i8042",
        embed: None,
        initrd: Some(("bin/i8042", Ramdisk::All)),
    },
    Program {
        package: "virtio-blk",
        bin: "virtio-blk",
        embed: None,
        initrd: Some(("bin/virtio-blk", Ramdisk::All)),
    },
    Program {
        package: "devdemo",
        bin: "devdemo",
        embed: None,
        initrd: Some(("bin/devdemo", Ramdisk::All)),
    },
    Program {
        package: "testprogs",
        bin: "fault_null",
        embed: Some("SUMI_TEST_FAULT_NULL_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "bad_ptr",
        embed: Some("SUMI_TEST_BAD_PTR_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "handle_rules",
        embed: Some("SUMI_TEST_HANDLE_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "exit_zero",
        embed: Some("SUMI_TEST_EXIT_ZERO_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "chan_rules",
        embed: Some("SUMI_TEST_CHAN_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "wait_rules",
        embed: Some("SUMI_TEST_WAIT_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "vmo_rules",
        embed: Some("SUMI_TEST_VMO_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "spawner",
        embed: Some("SUMI_TEST_SPAWNER_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "spawn_rules",
        embed: Some("SUMI_TEST_SPAWN_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "spin",
        embed: Some("SUMI_TEST_SPIN_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "blocker",
        embed: Some("SUMI_TEST_BLOCKER_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "hoarder",
        embed: Some("SUMI_TEST_HOARDER_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "authority_rules",
        embed: Some("SUMI_TEST_AUTHORITY_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "spawn_as",
        embed: Some("SUMI_TEST_SPAWN_AS_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "pingpong",
        embed: Some("SUMI_TEST_PINGPONG_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "chan_storm",
        embed: Some("SUMI_TEST_CHAN_STORM_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "copy_fault",
        embed: Some("SUMI_TEST_COPY_FAULT_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "read_fault",
        embed: Some("SUMI_TEST_READ_FAULT_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "spawn_fault",
        embed: Some("SUMI_TEST_SPAWN_FAULT_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "fpu_tls",
        embed: Some("SUMI_TEST_FPU_TLS_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "simd_fault",
        embed: Some("SUMI_TEST_SIMD_FAULT_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "thread_rules",
        embed: Some("SUMI_TEST_THREAD_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "thread_race",
        embed: Some("SUMI_TEST_THREAD_RACE_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "prio_spin",
        embed: Some("SUMI_TEST_PRIO_SPIN_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "futex_rules",
        embed: Some("SUMI_TEST_FUTEX_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "thread_storm",
        embed: Some("SUMI_TEST_THREAD_STORM_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "port_rules",
        embed: Some("SUMI_TEST_PORT_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "timer_rules",
        embed: Some("SUMI_TEST_TIMER_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "quota_rules",
        embed: Some("SUMI_TEST_QUOTA_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "job_rules",
        embed: Some("SUMI_TEST_JOB_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "wx_rules",
        embed: Some("SUMI_TEST_WX_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "irq_rules",
        embed: Some("SUMI_TEST_IRQ_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "hw_rules",
        embed: Some("SUMI_TEST_HW_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "heap_rules",
        embed: Some("SUMI_TEST_HEAP_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "call_rules",
        embed: Some("SUMI_TEST_CALL_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "blit_cost",
        embed: Some("SUMI_TEST_BLIT_COST_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "log_rules",
        embed: Some("SUMI_TEST_LOG_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "fb_rules",
        embed: Some("SUMI_TEST_FB_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "stream_rules",
        embed: Some("SUMI_TEST_STREAM_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "streamwriter",
        embed: Some("SUMI_TEST_STREAMWRITER_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "suspend_rules",
        embed: Some("SUMI_TEST_SUSPEND_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "counter",
        embed: Some("SUMI_TEST_COUNTER_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "suspender",
        embed: Some("SUMI_TEST_SUSPENDER_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "ns_rules",
        embed: Some("SUMI_TEST_NS_RULES_ELF"),
        initrd: None,
    },
    Program {
        package: "testprogs",
        bin: "ns_bootstub",
        embed: Some("SUMI_TEST_NS_BOOTSTUB_ELF"),
        initrd: None,
    },
    // The services boot's test services (`user/testconf/services.conf`).
    Program {
        package: "testprogs",
        bin: "selftest",
        embed: None,
        initrd: Some(("bin/selftest", Ramdisk::TestOnly)),
    },
    Program {
        package: "testprogs",
        bin: "nschild",
        embed: None,
        initrd: Some(("bin/nschild", Ramdisk::TestOnly)),
    },
    Program {
        package: "testprogs",
        bin: "startup_child",
        embed: None,
        initrd: Some(("bin/startup_child", Ramdisk::TestOnly)),
    },
    Program {
        package: "testprogs",
        bin: "opener",
        embed: None,
        initrd: Some(("bin/opener", Ramdisk::TestOnly)),
    },
    Program {
        package: "testprogs",
        bin: "crashy",
        embed: None,
        initrd: Some(("bin/crashy", Ramdisk::TestOnly)),
    },
    Program {
        package: "testprogs",
        bin: "alwayscrash",
        embed: None,
        initrd: Some(("bin/alwayscrash", Ramdisk::TestOnly)),
    },
    Program {
        package: "testprogs",
        bin: "hog",
        embed: None,
        initrd: Some(("bin/hog", Ramdisk::TestOnly)),
    },
    Program {
        package: "testprogs",
        bin: "keeper",
        embed: None,
        initrd: Some(("bin/keeper", Ramdisk::TestOnly)),
    },
];

/// Built programs: `(name, ELF path)` pairs.
pub type Elfs = Vec<(&'static str, PathBuf)>;

/// The built programs: what the kernel build embeds, and what goes into the ramdisk.
pub struct Built {
    /// `(environment variable, ELF path)` for each embedded program.
    pub embedded: Elfs,
    /// `(ramdisk path, ELF path)` for each ramdisk program.
    pub ramdisk: Elfs,
}

/// Builds the programs of a kernel build (`ktest` or not) into `target/user`: the ones it
/// embeds (ktest builds only) and the ones its ramdisk holds (with the test services if
/// `test_ramdisk`).
///
/// `x86_64-unknown-none` defaults to static-pie (an `ET_DYN` image, which the kernel's ELF
/// loader rejects), so programs are built with `-C relocation-model=static`, and linked at
/// `0x400000` by `user/sumi-rt/user.ld`. They are built without debuginfo (the workspace
/// release profile has it on), so the kernel image and the ramdisk stay small.
pub fn build(root: &Path, ktest: bool, test_ramdisk: bool) -> Result<Built, String> {
    let programs: Vec<&Program> = PROGRAMS
        .iter()
        .filter(|p| p.embedded(ktest).is_some() || p.in_ramdisk(test_ramdisk).is_some())
        .collect();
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
    packages.sort_unstable();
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
    Ok(Built {
        embedded: programs
            .iter()
            .filter_map(|p| Some((p.embedded(ktest)?, out.join(p.bin))))
            .collect(),
        ramdisk: programs
            .iter()
            .filter_map(|p| Some((p.in_ramdisk(test_ramdisk)?, out.join(p.bin))))
            .collect(),
    })
}
