//! Build and run orchestration for Sumi: `cargo xtask <build|run>`.

mod image;
mod qemu;

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: cargo xtask <build|run> [--cmdline <s>] [--headless] [--timeout <secs>]";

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
            image::build(&root, &cmdline)?;
            Ok(ExitCode::SUCCESS)
        }
        "run" => {
            image::build(&root, &cmdline)?;
            let status = qemu::run(&root, qemu::Mode::Interactive, &cmdline, headless, timeout)?;
            Ok(if status.success { ExitCode::SUCCESS } else { ExitCode::FAILURE })
        }
        _ => Err(format!("unknown command `{cmd}`\n{USAGE}")),
    }
}
