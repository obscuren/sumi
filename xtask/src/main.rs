//! Build and run orchestration for Sumi: `cargo xtask <build|run|test>`.

mod image;
mod qemu;
mod user;

use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: cargo xtask <build|run|test> [--cmdline <s>] [--headless] [--timeout <secs>]\n       cargo xtask test --boots   (only the normal boot check and the services boot)\n       cargo xtask screenshot <out.png> [--after <secs>]";

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives one level below the workspace root")
        .to_path_buf()
}

/// Takes `target/sumi/xtask.lock` exclusively, waiting for any other xtask run to release it.
///
/// Every run rebuilds and boots the one shared `target/sumi/esp`, so concurrent runs would boot
/// each other's images. Held until the returned file is dropped, i.e. across a whole command.
fn lock_esp(root: &Path) -> Result<File, String> {
    let dir = root.join("target/sumi");
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let path = dir.join("xtask.lock");
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            eprintln!("xtask: waiting for another xtask run ({})", path.display());
            file.lock()
                .map_err(|e| format!("cannot lock {}: {e}", path.display()))?;
        }
        Err(TryLockError::Error(e)) => return Err(format!("cannot lock {}: {e}", path.display())),
    }
    Ok(file)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("xtask: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().ok_or(USAGE)?;
    if cmd == "screenshot" {
        return screenshot(args);
    }
    let mut cmdline = String::new();
    let mut headless = false;
    let mut timeout = None;
    let mut boots_only = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--cmdline" => cmdline = args.next().ok_or("--cmdline needs a value")?,
            "--boots" => boots_only = true,
            "--headless" => headless = true,
            "--timeout" => {
                let v = args.next().ok_or("--timeout needs a value")?;
                timeout = Some(
                    v.parse::<u64>()
                        .map_err(|e| format!("bad --timeout: {e}"))?,
                );
            }
            _ => return Err(format!("unknown argument `{arg}`\n{USAGE}")),
        }
    }

    let root = workspace_root();
    let _lock = lock_esp(&root)?;
    match cmd.as_str() {
        "build" => {
            image::build(&root, &cmdline, false, false)?;
            Ok(ExitCode::SUCCESS)
        }
        "run" => {
            image::build(&root, &cmdline, false, false)?;
            write_disk(&root, false)?;
            let status = qemu::run(
                &root,
                qemu::Mode::Interactive,
                headless,
                timeout,
                qemu::CORES,
            )?;
            Ok(if status.success {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        "test" if boots_only => boots(&root),
        "test" => test(&root),
        _ => Err(format!("unknown command `{cmd}`\n{USAGE}")),
    }
}

/// `cargo xtask screenshot <out.png> [--after <secs>]`: boots headless and saves a screendump.
fn screenshot(mut args: impl Iterator<Item = String>) -> Result<ExitCode, String> {
    let out = PathBuf::from(args.next().ok_or(USAGE)?);
    let mut after = 20;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--after" => {
                after = args
                    .next()
                    .ok_or("--after needs a value")?
                    .parse::<u64>()
                    .map_err(|e| format!("bad --after: {e}"))?;
            }
            _ => return Err(format!("unknown argument `{arg}`\n{USAGE}")),
        }
    }
    let root = workspace_root();
    let _lock = lock_esp(&root)?;
    image::build(&root, "", false, false)?;
    write_disk(&root, false)?;
    qemu::screenshot(&root, &out, after)?;
    println!("xtask: wrote {}", out.display());
    Ok(ExitCode::SUCCESS)
}

/// The virtio disk's size: 4 MiB, 8192 sectors.
const DISK_BYTES: usize = 4 << 20;
/// A disk sector.
const SECTOR: usize = 512;

/// The virtio disk's contents: sector `n` begins with `SUMI` and `n` as a little-endian `u32`,
/// and the rest is zero.
fn disk_image() -> Vec<u8> {
    let mut disk = vec![0u8; DISK_BYTES];
    for (n, sector) in disk.as_chunks_mut::<SECTOR>().0.iter_mut().enumerate() {
        sector[..4].copy_from_slice(b"SUMI");
        sector[4..8].copy_from_slice(&(n as u32).to_le_bytes());
    }
    disk
}

/// Writes the virtio disk's image ([`qemu::DISK_IMAGE`]): afresh if `fresh` (before every
/// test boot), else only if it is missing (`run` keeps what an earlier run wrote).
fn write_disk(root: &Path, fresh: bool) -> Result<(), String> {
    let path = root.join(qemu::DISK_IMAGE);
    if !fresh && path.exists() {
        return Ok(());
    }
    fs::write(&path, disk_image()).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Seconds each test boot may take (QEMU under TCG is slow).
const TEST_TIMEOUT: u64 = 120;

/// Boots the ktest kernel once with `cmdline` on `cores` cores; returns whether it exited
/// successfully and its output.
fn boot_ktest(root: &Path, cmdline: &str, cores: u32) -> Result<qemu::Status, String> {
    image::build(root, cmdline, true, false)?;
    write_disk(root, true)?;
    let status = qemu::run(root, qemu::Mode::Test, true, Some(TEST_TIMEOUT), cores)?;
    if !status.success {
        match status.code {
            Some(c) => {
                eprintln!("xtask: boot (cmdline `{cmdline}`, -smp {cores}) exited with code {c}")
            }
            None => eprintln!(
                "xtask: boot (cmdline `{cmdline}`, -smp {cores}) timed out after {TEST_TIMEOUT}s"
            ),
        }
    }
    Ok(status)
}

/// The line the device manager logs once the PS/2 driver runs and its nodes are bound.
const I8042_BOUND: qemu::Step = qemu::Step::Seen {
    tag: "fudebako",
    text: "i8042 → /dev/kbd0 /dev/mouse0",
};

/// The lines the device manager and the disk driver log once the virtio disk is up and bound.
const BLK_BOUND: qemu::Step = qemu::Step::Seen {
    tag: "fudebako",
    text: "virtio-blk → /dev/blk0",
};
const BLK_UP: qemu::Step = qemu::Step::Seen {
    tag: "virtio-blk",
    text: "blk0: 8192 sectors of 512 bytes",
};

/// The normal boot check's script (non-test kernel and ramdisk): the ramdisk, the namespace
/// service (`ma`) that init (`mizu`) starts, the `cores` demo that the `apps` supervisor
/// starts from `etc/services.conf`, and (in any order) the device manager's PS/2 and virtio
/// disk drivers and the `devdemo` lines that show the disk read through `/dev/blk0` and a
/// call to `/svc/echo`.
const NORMAL_BOOT: &[qemu::Step] = &[
    qemu::Step::Expect {
        tag: "initrd",
        text: " files, ",
    },
    qemu::Step::Expect {
        tag: "ma",
        text: "namespace up",
    },
    I8042_BOUND,
    BLK_BOUND,
    BLK_UP,
    qemu::Step::Seen {
        tag: "devdemo",
        text: "blk0: 8192 sectors",
    },
    qemu::Step::Seen {
        tag: "devdemo",
        text: "echo replied",
    },
    qemu::Step::Expect {
        tag: "cores",
        text: "counter 400000 exact",
    },
];

/// Lines that fail a services boot (normal or test) at once, besides a `PANIC` line: `mizu`
/// never ends (carry 3), `ma` ending or not starting stops the system (spec §11.7), a config
/// error starts nothing, and a job that holds anything after its process exited (or whose
/// usage cannot be read) may leak.
const SERVICES_FAIL_ON: &[(&str, &str)] = &[
    ("kmain", "mizu: exited with"),
    ("kmain", "mizu: ended with"),
    ("mizu", "namespace service ma ended"),
    ("mizu", "services.conf:"),
    ("mizu", "cannot start ma"),
    ("", "still holds"),
    ("", "job usage unreadable"),
];

/// Lines that fail the normal boot check at once (besides [`SERVICES_FAIL_ON`]): no shipped
/// service crashes, fails to start or is given up on.
const NORMAL_BOOT_FAIL_ON: &[(&str, &str)] = &[
    ("", " crashed ("),
    ("", "cannot start "),
    ("", "gave up on "),
];

/// `SERVICES_FAIL_ON` and `extra`.
fn fail_on(extra: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
    SERVICES_FAIL_ON.iter().chain(extra).copied().collect()
}

/// Seconds the normal boot check may take.
const NORMAL_BOOT_TIMEOUT: u64 = 120;

/// Boots the normal (non-test) kernel and ramdisk and checks [`NORMAL_BOOT`].
fn normal_boot_check(root: &Path) -> Result<(), String> {
    image::build(root, "", false, false)?;
    write_disk(root, true)?;
    qemu::run_until(
        qemu::headless_command(root, qemu::CORES),
        NORMAL_BOOT,
        &fail_on(NORMAL_BOOT_FAIL_ON),
        std::time::Duration::from_secs(NORMAL_BOOT_TIMEOUT),
        None,
    )
}

/// The services boot's script (spec §15.3): `selftest`'s checks pass, and `mizu` gives up on
/// `crashy` (its restart cap) and on `flaky` (the supervisor whose child escalated), in any order.
/// The escalation is checked end to end (spec §12.4, final review I2): `flaky` gives up on
/// `alwayscrash`, stops its other child `echo2` (the `Stop` path) and exits with `EXIT_ESCALATE`
/// (3), which is the code `mizu` sees; `flaky` ending any other way fails at once
/// ([`SERVICES_BOOT_FAIL_ON`]). Once `selftest` reads the input devices, xtask types and moves the
/// mouse through the QEMU monitor (200 ms apart, `qemu::MONITOR_GAP`), and its `input` check
/// expects exactly that; once it has restarted `i8042` and reads `/dev/kbd0` again, xtask types
/// `c`.
const SERVICES_BOOT: &[qemu::Step] = &[
    qemu::Step::Expect {
        tag: "ma",
        text: "namespace up",
    },
    qemu::Step::Seen {
        tag: "mizu",
        text: "gave up on flaky",
    },
    qemu::Step::Seen {
        tag: "flaky",
        text: "alwayscrash crashed (exited with 1); gave up, escalating",
    },
    qemu::Step::Seen {
        tag: "flaky",
        text: "stopped echo2",
    },
    qemu::Step::Seen {
        tag: "mizu",
        text: "flaky crashed (exited with 3)",
    },
    qemu::Step::Seen {
        tag: "mizu",
        text: "gave up on crashy",
    },
    I8042_BOUND,
    BLK_BOUND,
    BLK_UP,
    // Review Focus 3: the disk driver restarted in mid-I/O serves again.
    qemu::Step::Seen {
        tag: "selftest",
        text: "blk_driver_restart_mid_io passed",
    },
    qemu::Step::Expect {
        tag: "selftest",
        text: "ready for input",
    },
    qemu::Step::Monitor("sendkey a"),
    qemu::Step::Monitor("sendkey shift-b"),
    qemu::Step::Monitor("mouse_move 10 -5"),
    qemu::Step::Monitor("mouse_button 1"),
    qemu::Step::Monitor("mouse_button 0"),
    // After `driver_restart` restarts i8042: its new interrupts deliver.
    qemu::Step::Expect {
        tag: "selftest",
        text: "ready for input after restart",
    },
    qemu::Step::Monitor("sendkey c"),
    qemu::Step::Expect {
        tag: "selftest",
        text: "all checks passed",
    },
];

/// Lines that fail the services boot at once (besides [`SERVICES_FAIL_ON`]): `selftest`
/// failing, and `flaky` ending other than by escalating (`bunchin`'s exit codes: 1 a bootstrap
/// handle missing, 2 no name, 4 no config, 5 no port or timer, 6 the port failed; 101 a panic
/// or out of memory; or killed).
const SERVICES_BOOT_FAIL_ON: &[(&str, &str)] = &[
    ("selftest", "FAILED"),
    ("mizu", "flaky crashed (exited with 1)"),
    ("mizu", "flaky crashed (exited with 2)"),
    ("mizu", "flaky crashed (exited with 4)"),
    ("mizu", "flaky crashed (exited with 5)"),
    ("mizu", "flaky crashed (exited with 6)"),
    ("mizu", "flaky crashed (exited with 101)"),
    ("mizu", "flaky crashed (killed"),
];

/// Seconds the services boot may take.
const SERVICES_BOOT_TIMEOUT: u64 = 300;

/// The services boot's QEMU monitor socket (for `Step::Monitor`).
const MONITOR_SOCKET: &str = "target/sumi/mon.sock";

/// Boots the normal kernel with the test ramdisk (`user/testconf/services.conf` and the test
/// services) and a fresh disk, and checks [`SERVICES_BOOT`].
fn services_boot_check(root: &Path) -> Result<(), String> {
    image::build(root, "", false, true)?;
    write_disk(root, true)?;
    let monitor = root.join(MONITOR_SOCKET);
    let mut cmd = qemu::headless_command(root, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    qemu::run_until(
        cmd,
        SERVICES_BOOT,
        &fail_on(SERVICES_BOOT_FAIL_ON),
        std::time::Duration::from_secs(SERVICES_BOOT_TIMEOUT),
        Some(&monitor),
    )
}

/// `cargo xtask test --boots`: only the normal boot check and the services boot, for running
/// them again and again (no host tests, no ktests).
fn boots(root: &Path) -> Result<ExitCode, String> {
    let normal = normal_boot_check(root)
        .inspect_err(|e| eprintln!("xtask: normal boot check failed: {e}"))
        .is_ok();
    if normal {
        println!("xtask: normal boot check passed");
    }
    let services = services_boot_check(root)
        .inspect_err(|e| eprintln!("xtask: services boot failed: {e}"))
        .is_ok();
    if services {
        println!("xtask: services boot passed");
    }
    Ok(if normal && services {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// The test that needs system integrity protection off, run in a boot of its own (ruling R5).
const SIP_OFF_TEST: &str = "sumi_kernel::object::authority::tests::debug_authority_reads_any";

/// The kernel's warning when it boots with system integrity protection off.
const SIP_OFF_WARNING: &str = "system integrity protection is off";

/// The test run alone in a boot on a single core, so the single-core path keeps working.
const SMP1_TEST: &str = "sumi_kernel::arch::x86_64::smp::tests::smp1_smoke";

/// The test run alone in a boot whose first two AP starts fail on purpose ([`AP_FAIL_FLAG`]):
/// the cores that come up still have dense indices.
const AP_FAIL_TEST: &str = "sumi_kernel::arch::x86_64::smp::tests::core_indices_stay_dense";

/// The kernel command-line word that fails the first two AP starts (ktest builds).
const AP_FAIL_FLAG: &str = "sumi.test_ap_fail";

/// The kernel's warning for the AP it gave up on in that boot.
const AP_FAIL_WARNING: &str = "given up on (test)";

/// The kernel command-line word that makes core 0 panic while the first AP starts (ktest
/// builds): `=hold` while the AP, not yet registered, holds the log lock; `=late` while it
/// waits for the panic before it registers.
const AP_PANIC_FLAG: &str = "sumi.test_ap_panic";

/// The kernel's panic messages in those boots.
const AP_PANIC_HOLD_MESSAGE: &str = "smp: panic while a starting core holds the log lock";
const AP_PANIC_LATE_MESSAGE: &str = "smp: panic while a starting core waits to register";

/// Boots the ktest kernel with `cmdline` on [`qemu::CORES`] cores for a panic that comes
/// before any test runs: such a boot ends in the harness's failure exit (`ktest: panic outside
/// a test`), which is what [`check_ap_panic_boot`] expects.
fn boot_ap_panic(root: &Path, cmdline: &str) -> Result<qemu::Status, String> {
    image::build(root, cmdline, true, false)?;
    qemu::run(
        root,
        qemu::Mode::Test,
        true,
        Some(TEST_TIMEOUT),
        qemu::CORES,
    )
}

/// Checks a `sumi.test_ap_panic` boot. Both kinds panic with their message before any test,
/// and exit with the harness's failure code. `=hold`: the starting core holds the log lock,
/// so the panic must not take it: it counts the core as not stopped and draws nothing.
/// `=late`: the core that registered after the stop must halt itself, and the panic is drawn.
fn check_ap_panic_boot(output: &str, code: Option<i32>, hold: bool) -> Result<(), String> {
    if code != Some(qemu::EXIT_FAILURE) {
        return Err(format!(
            "exit code {code:?}, not {} (a panic outside a test)",
            qemu::EXIT_FAILURE
        ));
    }
    let has = |s: &str| output.lines().any(|l| l.trim_end() == s);
    let message = if hold {
        AP_PANIC_HOLD_MESSAGE
    } else {
        AP_PANIC_LATE_MESSAGE
    };
    if !output.contains("PANIC: ") || !has(message) {
        return Err(format!("no panic with `{message}`"));
    }
    if output.contains("PANIC (nested)") {
        return Err("a nested panic".into());
    }
    if !has("ktest: panic outside a test") {
        return Err("no `ktest: panic outside a test` line".into());
    }
    let not_stopped = "panic: cores 1 did not stop";
    if hold {
        if !has(not_stopped) {
            return Err(format!("no `{not_stopped}` line"));
        }
        if !has("panic: 0 of 0 characters on screen") {
            return Err("the panic took the log lock from a running core".into());
        }
    } else {
        if output.contains("did not stop") {
            return Err("a core did not stop".into());
        }
        let late = "smp: the late core halted itself";
        if !has(late) {
            return Err(format!("no `{late}` line"));
        }
    }
    Ok(())
}

/// Host tests (default members only, never `--workspace`), kernel clippy (warnings are errors),
/// the normal boot check ([`NORMAL_BOOT`]), the services boot ([`SERVICES_BOOT`]), then the in-kernel tests: one boot for all normal
/// tests, one boot per `should_panic` test,
/// one boot with SIP off for [`SIP_OFF_TEST`], one with failed AP starts for [`AP_FAIL_TEST`],
/// two that panic while an AP starts ([`AP_PANIC_FLAG`]), and one single-core boot for
/// [`SMP1_TEST`]. All but the last run on [`qemu::CORES`] cores.
fn test(root: &Path) -> Result<ExitCode, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let host = std::process::Command::new(&cargo)
        .current_dir(root)
        .arg("test")
        .status()
        .map_err(|e| format!("failed to run cargo test: {e}"))?;
    if !host.success() {
        eprintln!("xtask: host tests failed, kernel tests skipped");
        return Ok(ExitCode::FAILURE);
    }
    if let Err(e) = image::clippy(root) {
        eprintln!("xtask: kernel clippy failed, kernel tests skipped: {e}");
        return Ok(ExitCode::FAILURE);
    }

    let mut ok = normal_boot_check(root)
        .inspect_err(|e| eprintln!("xtask: normal boot check failed: {e}"))
        .is_ok();
    if ok {
        println!("xtask: normal boot check passed");
    }
    let services = services_boot_check(root)
        .inspect_err(|e| eprintln!("xtask: services boot failed: {e}"))
        .is_ok();
    if services {
        println!("xtask: services boot passed");
    }
    ok &= services;

    let full = boot_ktest(root, "", qemu::CORES)?;
    ok &= full.success;
    let lines: Vec<&str> = full.output.lines().map(str::trim_end).collect();
    let should_panic: Vec<&str> = lines
        .iter()
        .filter_map(|l| l.strip_prefix("ktest: should_panic "))
        .collect();
    let expected = lines.iter().find_map(|l| {
        l.strip_prefix("ktest: should_panic_count ")?
            .trim()
            .parse::<usize>()
            .ok()
    });
    if expected != Some(should_panic.len()) {
        eprintln!(
            "xtask: should_panic count mismatch (kernel said {expected:?}, parsed {})",
            should_panic.len()
        );
        ok = false;
    }
    if let Err(e) = check_summary(&full.output) {
        eprintln!("xtask: {e}");
        ok = false;
    }
    for name in should_panic {
        let status = boot_ktest(root, &format!("ktest={name}"), qemu::CORES)?;
        let passed = panicked_as_expected(&status.output, name);
        if status.success && !passed {
            eprintln!("xtask: `{name}` exited successfully but did not report passing");
        }
        ok &= status.success && passed;
    }
    let sip_off = boot_ktest(
        root,
        &format!("sumi.sip=off ktest={SIP_OFF_TEST}"),
        qemu::CORES,
    )?;
    let sip_off_passed = check_sip_off_boot(&sip_off.output)
        .inspect_err(|e| eprintln!("xtask: SIP-off boot: {e}"))
        .is_ok();
    ok &= sip_off.success && sip_off_passed;
    let ap_fail = boot_ktest(
        root,
        &format!("{AP_FAIL_FLAG} ktest={AP_FAIL_TEST}"),
        qemu::CORES,
    )?;
    let ap_fail_passed = check_ap_fail_boot(&ap_fail.output)
        .inspect_err(|e| eprintln!("xtask: failed-AP boot: {e}"))
        .is_ok();
    ok &= ap_fail.success && ap_fail_passed;
    for (mode, hold) in [("hold", true), ("late", false)] {
        let status = boot_ap_panic(root, &format!("{AP_PANIC_FLAG}={mode}"))?;
        if let Err(e) = check_ap_panic_boot(&status.output, status.code, hold) {
            eprintln!("xtask: start-up panic boot ({AP_PANIC_FLAG}={mode}): {e}");
            ok = false;
        }
    }
    let smp1 = boot_ktest(root, &format!("ktest={SMP1_TEST}"), 1)?;
    let smp1_passed = check_alone(&smp1.output, SMP1_TEST)
        .inspect_err(|e| eprintln!("xtask: -smp 1 boot: {e}"))
        .is_ok();
    ok &= smp1.success && smp1_passed;
    if ok {
        println!("xtask: all tests passed");
    }
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Checks the full boot's `ktest: <n> passed` summary line: `n` must be positive and equal the
/// number of `test <name> ... ok` lines. Returns `n`.
fn check_summary(output: &str) -> Result<usize, String> {
    let lines = || output.lines().map(str::trim_end);
    let ok_lines = lines()
        .filter(|l| l.starts_with("test ") && l.ends_with(" ... ok"))
        .count();
    let summary = lines().find_map(|l| {
        l.strip_prefix("ktest: ")?
            .strip_suffix(" passed")?
            .trim()
            .parse::<usize>()
            .ok()
    });
    match summary {
        None => Err("missing `ktest: <n> passed` summary line".into()),
        Some(0) => Err("no kernel test ran (`ktest: 0 passed`)".into()),
        Some(n) if n != ok_lines => Err(format!(
            "`ktest: {n} passed` but {ok_lines} `test <name> ... ok` lines"
        )),
        Some(n) => Ok(n),
    }
}

/// Checks the output of the SIP-off boot: the kernel warned that SIP is off, and
/// [`SIP_OFF_TEST`] ran alone and passed.
fn check_sip_off_boot(output: &str) -> Result<(), String> {
    if !output.contains(SIP_OFF_WARNING) {
        return Err(format!("no `{SIP_OFF_WARNING}` warning"));
    }
    check_alone(output, SIP_OFF_TEST)
}

/// Checks the output of the failed-AP boot: the kernel gave up on an AP, and [`AP_FAIL_TEST`]
/// ran alone and passed.
fn check_ap_fail_boot(output: &str) -> Result<(), String> {
    if !output.contains(AP_FAIL_WARNING) {
        return Err(format!("no `{AP_FAIL_WARNING}` warning"));
    }
    check_alone(output, AP_FAIL_TEST)
}

/// Checks the output of a `ktest=<name>` boot of a normal test: `name` ran alone and passed.
fn check_alone(output: &str, name: &str) -> Result<(), String> {
    let pass = format!("test {name} ... ok");
    if !output.lines().any(|l| l.trim_end() == pass) {
        return Err(format!("no `{pass}` line"));
    }
    match check_summary(output)? {
        1 => Ok(()),
        n => Err(format!("{n} tests ran, not 1")),
    }
}

/// Whether a `should_panic` boot printed the harness's pass line for `name`. The exit code alone
/// is not enough: it does not say which test ran.
fn panicked_as_expected(output: &str, name: &str) -> bool {
    let pass = format!("test {name} ... ok (panicked as expected)");
    output.lines().any(|l| l.trim_end() == pass)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str =
        "ktest: should_panic_count 0\ntest a::one ... ok\ntest a::two ... ok\nktest: 2 passed\n";

    #[test]
    fn disk_sectors_are_numbered() {
        let disk = disk_image();
        assert_eq!(disk.len(), 8192 * SECTOR);
        for n in [0usize, 7, 100, 8191] {
            let sector = &disk[n * SECTOR..(n + 1) * SECTOR];
            assert_eq!(&sector[..4], b"SUMI");
            assert_eq!(sector[4..8], (n as u32).to_le_bytes());
            assert!(sector[8..].iter().all(|&b| b == 0));
        }
    }

    #[test]
    fn summary_matching_ok_lines_passes() {
        assert_eq!(check_summary(FULL), Ok(2));
    }

    #[test]
    fn summary_missing_fails() {
        assert!(check_summary("test a::one ... ok\n").is_err());
    }

    #[test]
    fn zero_passed_fails() {
        assert!(check_summary("ktest: should_panic_count 0\nktest: 0 passed\n").is_err());
    }

    #[test]
    fn summary_disagreeing_with_ok_lines_fails() {
        assert!(check_summary("test a::one ... ok\nktest: 2 passed\n").is_err());
        assert!(
            check_summary("test a::one ... ok\ntest a::two ... ok\nktest: 1 passed\n").is_err()
        );
    }

    #[test]
    fn sip_off_boot_needs_warning_ok_line_and_one_test() {
        let ok_line = format!("test {SIP_OFF_TEST} ... ok");
        let good = format!("[warn] sip  {SIP_OFF_WARNING}\n{ok_line}\nktest: 1 passed\n");
        assert_eq!(check_sip_off_boot(&good), Ok(()));
        let no_warning = format!("{ok_line}\nktest: 1 passed\n");
        assert!(check_sip_off_boot(&no_warning).is_err());
        let other = format!("{SIP_OFF_WARNING}\ntest a::b ... ok\nktest: 1 passed\n");
        assert!(check_sip_off_boot(&other).is_err(), "another test's line");
        let failed = format!("{SIP_OFF_WARNING}\ntest {SIP_OFF_TEST} ... FAILED\n");
        assert!(check_sip_off_boot(&failed).is_err());
        let two = format!("{SIP_OFF_WARNING}\n{ok_line}\ntest a::b ... ok\nktest: 2 passed\n");
        assert!(check_sip_off_boot(&two).is_err(), "more than the one test");
    }

    #[test]
    fn smp1_boot_needs_its_ok_line_and_one_test() {
        let ok_line = format!("test {SMP1_TEST} ... ok");
        assert_eq!(
            check_alone(&format!("{ok_line}\nktest: 1 passed\n"), SMP1_TEST),
            Ok(())
        );
        assert!(
            check_alone("ktest: 1 passed\n", SMP1_TEST).is_err(),
            "no ok line"
        );
        let other = "test a::b ... ok\nktest: 1 passed\n";
        assert!(
            check_alone(other, SMP1_TEST).is_err(),
            "another test's line"
        );
        let two = format!("{ok_line}\ntest a::b ... ok\nktest: 2 passed\n");
        assert!(
            check_alone(&two, SMP1_TEST).is_err(),
            "more than the one test"
        );
        let failed = format!("test {SMP1_TEST} ... FAILED\n");
        assert!(check_alone(&failed, SMP1_TEST).is_err());
    }

    #[test]
    fn ap_fail_boot_needs_warning_and_ok_line() {
        let ok_line = format!("test {AP_FAIL_TEST} ... ok");
        let good = format!("cpu  APIC id 1: {AP_FAIL_WARNING}\n{ok_line}\nktest: 1 passed\n");
        assert_eq!(check_ap_fail_boot(&good), Ok(()));
        let no_warning = format!("{ok_line}\nktest: 1 passed\n");
        assert!(check_ap_fail_boot(&no_warning).is_err());
        let failed = format!("{AP_FAIL_WARNING}\ntest {AP_FAIL_TEST} ... FAILED\n");
        assert!(check_ap_fail_boot(&failed).is_err());
    }

    #[test]
    fn ap_panic_boots_need_their_outcome() {
        let fail = Some(qemu::EXIT_FAILURE);
        let tail = "ktest: panic outside a test\n";
        let hold = format!(
            "PANIC: panicked at x.rs:1:1:\n{AP_PANIC_HOLD_MESSAGE}\npanic: cores 1 did not stop\n\
             panic: 0 of 0 characters on screen\n{tail}"
        );
        assert_eq!(check_ap_panic_boot(&hold, fail, true), Ok(()));
        assert!(
            check_ap_panic_boot(&hold, Some(33), true).is_err(),
            "exit code"
        );
        assert!(check_ap_panic_boot(&hold, None, true).is_err(), "timed out");
        assert!(
            check_ap_panic_boot(&hold, fail, false).is_err(),
            "other mode"
        );
        let stolen = format!(
            "PANIC: panicked at x.rs:1:1:\n{AP_PANIC_HOLD_MESSAGE}\n\
             panic: 70 of 70 characters on screen\n{tail}"
        );
        assert!(
            check_ap_panic_boot(&stolen, fail, true).is_err(),
            "lock taken"
        );
        let nested = format!("{hold}PANIC (nested)\n");
        assert!(check_ap_panic_boot(&nested, fail, true).is_err(), "nested");

        let late = format!(
            "PANIC: panicked at x.rs:1:1:\n{AP_PANIC_LATE_MESSAGE}\n\
             panic: 70 of 70 characters on screen\nsmp: the late core halted itself\n{tail}"
        );
        assert_eq!(check_ap_panic_boot(&late, fail, false), Ok(()));
        let ran_on = late.replace("halted itself", "ran on after the panic");
        assert!(check_ap_panic_boot(&ran_on, fail, false).is_err(), "ran on");
        let stuck = format!("{late}panic: cores 1 did not stop\n");
        assert!(
            check_ap_panic_boot(&stuck, fail, false).is_err(),
            "not stopped"
        );
    }

    #[test]
    fn should_panic_boot_needs_its_ok_line() {
        let out = "PANIC: boom\ntest a::boom ... ok (panicked as expected)\n";
        assert!(panicked_as_expected(out, "a::boom"));
        assert!(
            !panicked_as_expected(out, "a::other"),
            "another test's line"
        );
        assert!(!panicked_as_expected(out, "a::b"), "prefix of the name");
        assert!(
            !panicked_as_expected("PANIC: boom\n", "a::boom"),
            "no line at all"
        );
        assert!(!panicked_as_expected(
            "test a::boom ... FAILED (did not panic)\n",
            "a::boom"
        ));
    }
}
