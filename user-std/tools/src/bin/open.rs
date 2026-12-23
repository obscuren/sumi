//! `open`: opens files in the desktop's apps, and starts apps (`open`, `tell` and `security`
//! design §3 to §5). It works only when the shell of a Suzuri window starts it, which gives it a
//! connection of its own to `appd`.
//!
//! What it does and says is [`tools::open`]. It leaves Ctrl+C alone, so that ends it, also at
//! its question, and then nothing more is sent. Exit codes: 0 everything was opened; 1 something
//! was not, or a choice was not stored; 2 a bad command line.
//!
//! It must stay a static program: `appd` trusts its code by name, and the loader would run what
//! `LD_PRELOAD` names under that name (xtask's `pie::TRUSTED`).

use std::path::PathBuf;
use std::process::ExitCode;

use tools::open::{Args, connect, run, user};
use tools::specs::OPEN;

fn main() -> ExitCode {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let args =
        Args::new(&OPEN.args(), PathBuf::new(), home).unwrap_or_else(|why| OPEN.usage_error(&why));
    let (mut desk, mut user) = (connect(), user());
    run(
        &args,
        desk.as_mut().map(|d| d.as_mut() as _),
        user.as_mut().map(|u| u.as_mut() as _),
        &mut std::io::stderr(),
    )
}
