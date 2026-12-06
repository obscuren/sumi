//! Build and run orchestration for Sumi: `cargo xtask <build|run|test>`.

mod image;
mod qemu;
mod user;

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: cargo xtask <build|run|test> [--cmdline <s>] [--headless] [--timeout <secs>]\n       cargo xtask screenshot <out.png> [--after <secs>]";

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
    if cmd == "screenshot" {
        return screenshot(args);
    }
    let mut cmdline = String::new();
    let mut headless = false;
    let mut timeout = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--cmdline" => cmdline = args.next().ok_or("--cmdline needs a value")?,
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
    match cmd.as_str() {
        "build" => {
            image::build(&root, &cmdline, false)?;
            Ok(ExitCode::SUCCESS)
        }
        "run" => {
            image::build(&root, &cmdline, false)?;
            let status = qemu::run(&root, qemu::Mode::Interactive, headless, timeout)?;
            Ok(if status.success {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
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
    image::build(&root, "", false)?;
    qemu::screenshot(&root, &out, after)?;
    println!("xtask: wrote {}", out.display());
    Ok(ExitCode::SUCCESS)
}

/// Seconds each test boot may take (QEMU under TCG is slow).
const TEST_TIMEOUT: u64 = 120;

/// Boots the ktest kernel once with `cmdline`; returns whether it exited successfully and its output.
fn boot_ktest(root: &std::path::Path, cmdline: &str) -> Result<qemu::Status, String> {
    image::build(root, cmdline, true)?;
    let status = qemu::run(root, qemu::Mode::Test, true, Some(TEST_TIMEOUT))?;
    if !status.success {
        match status.code {
            Some(c) => eprintln!("xtask: boot (cmdline `{cmdline}`) exited with code {c}"),
            None => eprintln!("xtask: boot (cmdline `{cmdline}`) timed out after {TEST_TIMEOUT}s"),
        }
    }
    Ok(status)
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
    if !lines.iter().any(|l| {
        l.strip_prefix("ktest: ").is_some_and(|r| {
            r.ends_with(" passed") && r[..r.len() - 7].trim().parse::<usize>().is_ok()
        })
    }) {
        eprintln!("xtask: missing `ktest: <n> passed` summary line");
        ok = false;
    }
    for name in should_panic {
        ok &= boot_ktest(root, &format!("ktest={name}"))?.success;
    }
    if ok {
        println!("xtask: all tests passed");
    }
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
