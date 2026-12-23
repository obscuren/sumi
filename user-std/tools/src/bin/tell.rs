//! `tell`: lists the apps that run, shows what one can do, and sends it an action (`open`,
//! `tell` and `security` design §3). It works only when the shell of a Suzuri window starts it,
//! which gives it a connection of its own to `appd`.
//!
//! What it does and says is [`tools::tell`]. Ctrl+C ends it. `appd` then takes its request back,
//! unless the app has it already. Exit codes: 0 it was done; 1 it was not, or nobody
//! knows; 2 a bad command line.
//!
//! It must stay a static program: `appd` trusts its code by name, and the loader would run what
//! `LD_PRELOAD` names under that name (xtask's `pie::TRUSTED`).

use std::process::ExitCode;

use tools::Out;
use tools::specs::TELL;
use tools::tell::{Args, connect, run};

fn main() -> ExitCode {
    let args = Args::new(&TELL.args_until_operand()).unwrap_or_else(|why| TELL.usage_error(&why));
    let (mut desk, mut lines) = (connect(), Vec::new());
    let status = run(
        &args,
        desk.as_mut().map(|d| d.as_mut() as _),
        &mut lines,
        &mut std::io::stderr(),
    );
    Out::new("tell").put(&lines);
    status
}
