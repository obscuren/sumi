//! Build and run orchestration for Sumi: `cargo xtask <build|run|test>`.

mod image;
mod qemu;

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: cargo xtask <build|run|test> [--cmdline <s>] [--headless] [--timeout <secs>]";

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives one level below the workspace root")
        .to_path_buf()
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
    let mut cmdline = String::new();
    let mut headless = false;
    let mut timeout = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--cmdline" => cmdline = args.next().ok_or("--cmdline needs a value")?,
            "--headless" => headless = true,
            "--timeout" => {
                let v = args.next().ok_or("--timeout needs a value")?;
                timeout = Some(v.parse::<u64>().map_err(|e| format!("bad --timeout: {e}"))?);
            }
            _ => return Err(format!("unknown argument `{arg}`\n{USAGE}")),
        }
    }

    let root = workspace_root();
    match cmd.as_str() {
        "build" => {
            image::build(&root, &cmdline, false)?;
            Ok(ExitCode::SUCCESS)
        }
        "run" => {
            image::build(&root, &cmdline, false)?;
            let status = qemu::run(&root, qemu::Mode::Interactive, headless, timeout)?;
            Ok(if status.success { ExitCode::SUCCESS } else { ExitCode::FAILURE })
        }
        "test" => test(&root),
        _ => Err(format!("unknown command `{cmd}`\n{USAGE}")),
    }
}

/// Seconds each test boot may take (QEMU under TCG is slow).
const TEST_TIMEOUT: u64 = 120;

/// Boots the ktest kernel once with `cmdline`; returns whether it exited successfully and its output.
fn boot_ktest(root: &std::path::Path, cmdline: &str) -> Result<qemu::Status, String> {
    image::build(root, cmdline, true)?;
    qemu::run(root, qemu::Mode::Test, true, Some(TEST_TIMEOUT))
}

/// Host tests (default members only, never `--workspace`), then the in-kernel tests: one boot
/// for all normal tests plus one boot per `should_panic` test.
fn test(root: &std::path::Path) -> Result<ExitCode, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let host = std::process::Command::new(&cargo)
        .current_dir(root)
        .arg("test")
        .status()
        .map_err(|e| format!("failed to run cargo test: {e}"))?;
    if !host.success() {
        return Ok(ExitCode::FAILURE);
    }

    let full = boot_ktest(root, "")?;
    let mut ok = full.success;
    let should_panic: Vec<&str> =
        full.output.lines().filter_map(|l| l.strip_prefix("ktest: should_panic ")).collect();
    for name in should_panic {
        ok &= boot_ktest(root, &format!("ktest={name}"))?.success;
    }
    if ok {
        println!("xtask: all tests passed");
    }
    Ok(if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}
