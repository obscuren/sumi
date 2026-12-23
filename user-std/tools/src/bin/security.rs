//! `security`: shows what the user has chosen to trust and takes it back (`open`, `tell` and
//! `security` design §3). `security apps` works only when the shell of a Suzuri window starts it,
//! which gives it a connection of its own to `appd`.
//!
//! What it does and says is [`tools::security`]. Exit codes: 0 it was done; 1 it was not, or
//! nobody knows; 2 a bad command line.
//!
//! It must stay a static program: `appd` trusts its code by name, and the loader would run what
//! `LD_PRELOAD` names under that name (xtask's `pie::TRUSTED`).

use std::path::PathBuf;
use std::process::ExitCode;

use tools::Out;
use tools::security::{Args, connect, run};
use tools::specs::SECURITY;

fn main() -> ExitCode {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let args = Args::new(&SECURITY.args(), PathBuf::new(), home)
        .unwrap_or_else(|why| SECURITY.usage_error(&why));
    let mut desk = args.needs_desktop().then(connect).flatten();
    let mut lines = Vec::new();
    let status = run(
        &args,
        desk.as_mut().map(|d| d.as_mut() as _),
        &mut lines,
        &mut std::io::stderr(),
    );
    Out::new("security").put(&lines);
    status
}
