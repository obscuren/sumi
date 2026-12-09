//! `env [-i] [-u NAME]... [NAME=VALUE]... [COMMAND [ARG]...]`: runs COMMAND with the
//! environment changed, or without one prints the environment, a `NAME=value` a line. Its own
//! flags end at its first operand (ruling T5-C7), so COMMAND's flags are COMMAND's.
//!
//! Exit statuses: COMMAND's (130 if it was killed); 127 if COMMAND is not there, 126 if it could
//! not be started otherwise; 2 a usage error.

use std::ffi::OsString;
use std::process::{Command, ExitCode};

use tools::{Out, Tool, platform, specs};

fn main() -> ExitCode {
    let args = specs::ENV.args_until_operand();
    let mut vars: Vec<(OsString, OsString)> = if args.has("i") {
        Vec::new()
    } else {
        std::env::vars_os().collect()
    };
    for name in args.values("u") {
        vars.retain(|(n, _)| n != name);
    }
    let mut operands = args.operands.iter().peekable();
    while let Some((name, value)) = operands.peek().and_then(|o| o.split_once('=')) {
        if name.is_empty() {
            break;
        }
        vars.retain(|(n, _)| n != name);
        vars.push((name.into(), value.into()));
        operands.next();
    }
    let Some(program) = operands.next() else {
        let mut out = Out::new("env");
        for (name, value) in &vars {
            let mut line = name.as_encoded_bytes().to_vec();
            line.push(b'=');
            line.extend_from_slice(value.as_encoded_bytes());
            out.line(&line);
        }
        out.flush();
        return ExitCode::SUCCESS;
    };
    let mut command = Command::new(program);
    command.args(operands).env_clear().envs(vars);
    match platform::run(&mut command) {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(e) => {
            let mut tool = Tool::new("env");
            tool.fail(program, &e);
            let not_there = e.kind() == std::io::ErrorKind::NotFound;
            ExitCode::from(if not_there { 127 } else { 126 })
        }
    }
}
