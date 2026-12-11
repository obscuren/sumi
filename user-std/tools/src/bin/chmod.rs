//! `chmod MODE FILE...` (phase 7.8 Task 5): sets each FILE's mode, octal or symbolic
//! (`tools::system::chmod_mode`), each from its own mode. Only a node's owner may change its
//! mode (the server says so: `permission denied`). A MODE that starts with `-` (`-x`, `-w,+r`)
//! is the mode, not an option: `chmod` has no options but `--help`.

use std::path::Path;
use std::process::ExitCode;

use sumi_args::Usage;
use tools::{Tool, platform, specs, system};

fn main() -> ExitCode {
    let spec = &specs::CHMOD;
    let mut words = Vec::new();
    for arg in std::env::args_os().skip(1) {
        match arg.into_string() {
            Ok(a) => words.push(a),
            Err(a) => spec.usage_error(&format!("not UTF-8: {}", a.to_string_lossy())),
        }
    }
    // A first word `-…` (but `--…`) is a mode: every word is then an operand.
    if words
        .first()
        .is_some_and(|w| w.len() > 1 && w.starts_with('-') && !w.starts_with("--"))
    {
        words.insert(0, "--".into());
    }
    let operands = match spec.parse(words.into_iter()) {
        Ok(parsed) => parsed.operands,
        Err(Usage::Help) => {
            print!("{}", spec.help());
            return ExitCode::SUCCESS;
        }
        Err(Usage::Error(e)) => spec.usage_error(&e),
    };
    let Some((mode, files)) = operands.split_first() else {
        spec.usage_error("missing MODE");
    };
    if files.is_empty() {
        spec.usage_error("missing FILE");
    }
    // A mode that is wrong is wrong for every file: said once, before any is changed.
    if let Err(why) = system::chmod_mode(mode, 0) {
        spec.usage_error(&why);
    }
    let mut tool = Tool::new("chmod");
    for file in files {
        let path = Path::new(file);
        let done = std::fs::metadata(path).and_then(|m| {
            // `chmod_mode` accepted `mode` once: it accepts it for any old mode.
            let old = u16::try_from(platform::mode(&m)).unwrap_or(0);
            let new = system::chmod_mode(mode, old).unwrap_or(old);
            platform::set_mode(path, u32::from(new))
        });
        if let Err(e) = done {
            tool.fail(file, &e);
        }
    }
    tool.status()
}
